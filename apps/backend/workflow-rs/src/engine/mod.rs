//! The automation engine: the port of `handlers/automation/*`,
//! `lib/automation/{limits,step-error,resolve-email}.ts`,
//! `queues/automation.{queue,worker,sweeper}.ts` and
//! `subscribers/automation.subscriber.ts` from the TypeScript service.
//!
//! # Shared with TypeScript during the cutover
//!
//! Jobs run on the same BullMQ queue as TS (`automation-queue`, prefix
//! `bull`, through [`reloop_service::jobs`]) with the same job name
//! (`run_step`), job id (`auto-step-<stepRunId>`), data
//! (`{type, enrollmentId, stepRunId, organizationId}`) and options
//! (attempts 5, exponential from 2 s, `delay`). A TS and a Rust worker can
//! consume the queue side by side and either may produce; nothing has to be
//! drained. The NATS subscribers use TS's subjects and queue group
//! (`automation-enroll-workers`), so each contact event is handled once.
//!
//! # Guarantees (from the TS fix in e9be46d82)
//!
//! - A step run executes only for the worker whose conditional
//!   `pending → running` update won; its `started_at` is the claim token, and
//!   every later write on the row is conditional on it ([`store::claim`]).
//!   This holds across runtimes.
//! - Mail sends carry `Idempotency-Key: automation:<enrollment>:<stepRun>`
//!   and time out after 60 s, well inside the 15 min stale window.
//! - Finishing a step, moving the enrollment and inserting the next step run
//!   commit in one transaction; the next job is queued after commit. Enrolling
//!   inserts the run and its first step in one transaction.
//! - The sweeper (every 60 s) re-queues due `pending` steps of active runs
//!   whose job was lost and reopens steps `running` for over 15 min.
//! - Runaway backstops: 250 step runs per enrollment, 50 emails per contact
//!   per automation per 24 h, delays capped at 365 days.
//! - Identity comes from the database: the job payload's organization is
//!   only logged; contact bus events only touch rows of the organization the
//!   event names (both id and organization are in the `WHERE`).
//!
//! # Wiring (main.rs)
//!
//! ```ignore
//! let engine = engine::Engine::new(engine::EngineConfig {
//!     redis_url: config.redis_url.clone(),
//!     base_url: config.base_url.clone(),
//!     internal_secret: config.internal_secret.clone(),
//!     http: http.clone(),
//! });
//! let state = AppState { engine, .. };
//! let handles = engine::spawn(state.clone(), reloop_service::shutdown::wait());
//! reloop_service::server::serve(listener, app).await?;
//! handles.join().await; // drains in-flight steps
//! ```

pub mod enroll;
pub mod executor;
pub mod limits;
pub mod mail;
pub mod queue;
pub mod resolve_email;
pub mod store;
pub mod subscribers;
pub mod sweeper;
pub mod vars;
pub mod worker;

#[cfg(test)]
mod tests;

use std::{future::Future, sync::Arc};

use serde_json::{Map, Value};
use tokio::task::JoinHandle;

pub use self::{
	enroll::{AutomationRef, EnrollContext, EnrollError, EnrollOutcome, SkipReason},
	executor::Deps,
	queue::AutomationQueue,
};
use crate::state::AppState;

/// What [`Engine::new`] needs from the service config.
#[derive(Clone)]
pub struct EngineConfig {
	/// `REDIS_URL` (BullMQ connection).
	pub redis_url: String,
	/// `BASE_URL`; the mail API is `<base>/api/mail/v1/send`.
	pub base_url: String,
	/// `RELOOP_INTERNAL_SECRET`, sent to mail with the user/org headers.
	pub internal_secret: String,
	/// Outbound client from `reloop_service::http`.
	pub http: reqwest::Client,
}

/// The engine handle kept in `AppState` (`state.engine`): the queue and the
/// side effects a step has (mail send, enqueue). Cheap to clone.
#[derive(Clone)]
pub struct Engine {
	queue: AutomationQueue,
	deps: Deps,
}

impl Engine {
	pub fn new(config: EngineConfig) -> Self {
		let queue = AutomationQueue::new(&config.redis_url);
		let mailer = mail::HttpMailer::new(config.http, &config.base_url, config.internal_secret);
		Self {
			deps: Deps {
				mailer: Arc::new(mailer),
				enqueue: Arc::new(queue.clone()),
			},
			queue,
		}
	}

	/// An engine with other side effects (tests).
	pub fn with_deps(queue: AutomationQueue, deps: Deps) -> Self {
		Self { queue, deps }
	}

	pub fn queue(&self) -> &AutomationQueue {
		&self.queue
	}

	pub fn deps(&self) -> &Deps {
		&self.deps
	}
}

/// Enroll one contact in one automation (`enrollContactInAutomation`), for
/// `POST /v1/automations/:id/enroll`. The caller has checked that the
/// automation belongs to the caller's organization, is active and not
/// deleted, and that the contact is sendable. Honors `reentry` under the
/// same advisory lock TS takes (`hashtext('<automationId>:<contactId>')`).
///
/// Errors: [`EnrollError::InvalidDelay`] (the first step is a delay over the
/// cap or malformed; nothing was written) and [`EnrollError::Db`].
pub async fn enroll(
	state: &AppState,
	automation: AutomationRef<'_>,
	contact_id: &str,
	context: Option<EnrollContext>,
) -> Result<EnrollOutcome, EnrollError> {
	enroll::enroll_contact(
		&state.db,
		&state.engine.deps,
		automation,
		contact_id,
		context,
	)
	.await
}

/// Enroll a contact in every active automation of `organization_id` whose
/// trigger is `trigger_event` (`enrollContactInMatchingAutomations`), for
/// `POST /v1/events/track`. Returns how many runs started; one automation
/// failing is logged and does not stop the others.
pub async fn enroll_matching(
	state: &AppState,
	organization_id: &str,
	contact_id: &str,
	trigger_event: &str,
	properties: Map<String, Value>,
) -> anyhow::Result<u64> {
	enroll::enroll_matching(
		&state.db,
		&state.engine.deps,
		organization_id,
		contact_id,
		trigger_event,
		properties,
	)
	.await
}

/// Cancel one active run of `organization_id`. Its queued steps skip
/// themselves when they fire. `false` when there was no such active run.
/// No TS route cancels a single run yet; kept for the routes.
#[allow(dead_code)]
pub async fn cancel_enrollment(
	state: &AppState,
	organization_id: &str,
	enrollment_id: &str,
) -> anyhow::Result<bool> {
	Ok(store::cancel_enrollment(&state.db, organization_id, enrollment_id).await?)
}

/// Called by the activate route after the new version is committed. TS has
/// no activation side effect: new runs start from the next tracked event,
/// and steps of runs pinned to older versions carry on. Kept as a hook so
/// the routes don't change if that ever does.
pub async fn on_activate(
	_state: &AppState,
	organization_id: &str,
	automation_id: &str,
) -> anyhow::Result<()> {
	tracing::info!(organization_id, automation_id, "automation activated");
	Ok(())
}

/// Called by the pause (and delete) route after the status is committed.
/// As in TS, pausing is lazy: each queued step that fires while the
/// automation is paused or deleted cancels its run (`execute-step.ts`), so
/// nothing is removed from the queue here, and re-activating before a
/// delayed step fires lets that run carry on.
pub async fn on_pause(
	_state: &AppState,
	organization_id: &str,
	automation_id: &str,
) -> anyhow::Result<()> {
	tracing::info!(organization_id, automation_id, "automation paused");
	Ok(())
}

/// The engine's background tasks.
pub struct Handles {
	worker: worker::WorkerSlot,
	starter: JoinHandle<()>,
	sweeper: JoinHandle<()>,
	subscribers: Vec<JoinHandle<()>>,
}

impl Handles {
	/// Stops taking jobs and waits for in-flight steps (bounded by the
	/// worker's shutdown grace; anything cut off is reopened by a sweeper
	/// and replays its send through the idempotency key), then stops the
	/// sweeper and the subscribers.
	pub async fn join(self) {
		self.starter.abort();
		if let Some(handle) = self.worker.lock().await.take() {
			handle.shutdown().await;
		}
		self.sweeper.abort();
		for handle in self.subscribers {
			handle.abort();
		}
	}
}

/// Starts the BullMQ worker (`automation-queue`, concurrency 10), the
/// sweeper (every 60 s, stopped when `shutdown` resolves) and the contact
/// subscribers. Never fails: while Redis is down the worker start is retried
/// in the background; NATS subscriptions retry on their own.
pub fn spawn(state: AppState, shutdown: impl Future<Output = ()> + Send + 'static) -> Handles {
	let subscribers = subscribers::spawn(&state.bus, &state.db);
	let (worker, starter) = worker::spawn(state.clone());
	let sweeper = sweeper::spawn(state.db.clone(), state.engine.deps.clone(), shutdown);
	Handles {
		worker,
		starter,
		sweeper,
		subscribers,
	}
}
