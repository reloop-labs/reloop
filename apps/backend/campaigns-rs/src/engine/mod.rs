//! The campaign send engine: the port of `lib/campaign/*` and
//! `queues/campaign.{queue,worker}.ts` from the TypeScript service.
//!
//! Jobs run on the same BullMQ queue as TS (`campaign-send`, through
//! `reloop_service::jobs`; see [`queue`]) with the same names, ids, data and options, so
//! TS and Rust workers can share it during a cutover. The queue is only a
//! timer: what to send is re-derived from `campaign` and `campaign_recipient`
//! on every run, and [`worker::reconcile`] re-queues campaigns whose jobs
//! were lost.
//!
//! # Guarantees (kept from the TS fix in 7bd0d68a4, some tightened)
//!
//! - A recipient is sent only by the worker whose conditional
//!   `pending → sending` update won, and only while the campaign is
//!   `sending` ([`claim::claim`]). This holds across runtimes: a TS and a
//!   Rust worker on the same campaign cannot both send one recipient. Every
//!   terminal transition is conditional on `sending`, with its counter in
//!   the same statement.
//! - Rows stuck in `sending` are reset to `pending` only after
//!   [`claim::SENDING_STALE`] (10 min); mail calls time out at 60 s; each
//!   send carries `Idempotency-Key: campaign:<cmp>:<crcp>`, so even that
//!   resend is deduplicated by mail.
//! - The launching API key id rides in the job data (start job included,
//!   which TS dropped) and is sent to mail as `x-reloop-api-key-id` with the
//!   internal secret.
//! - Right before each send: suppression, block, unsubscribe, contact
//!   existence and group/channel membership are re-checked.
//! - Cancel flips the campaign first (so no new claim can win) and then
//!   skips pending and stale rows; in-flight sends finish as what they were.
//! - A campaign is never `sent` with zero recipients; the start job rejects
//!   drafts and early schedules.
//!
//! # Wiring (main.rs)
//!
//! ```ignore
//! let state = AppState { jobs: engine::queue::CampaignQueue::new(&config.redis_url, redis.clone()), .. };
//! let workers = engine::spawn_workers(state.clone(), reloop_service::shutdown::wait()).await;
//! reloop_service::server::serve(listener, app).await?;
//! workers.join().await; // drains in-flight sends
//! ```

pub mod audience;
pub mod batch;
pub mod claim;
pub mod complete;
pub mod dispatch;
pub mod interpolate;
pub mod mail;
pub mod membership;
pub mod model;
pub mod queue;
pub mod recipient;
pub mod snapshot;
pub mod subscribers;
pub mod unsubscribe;
pub mod worker;

#[cfg(test)]
mod tests;

use std::{future::Future, sync::Arc, time::Duration};

use anyhow::Context;
use chrono::{DateTime, Utc};
use reloop_service::jobs::{self, BullmqResult, WorkerConfig, WorkerHandle};
use tokio::{sync::Mutex, task::JoinHandle};

use self::{dispatch::CampaignJob, interpolate::Vars, mail::MailAuth};
pub use self::{mail::MailError, snapshot::AudienceError};
use crate::state::AppState;

/// Start sending now ("send" / `sendImmediately`), after the campaign was
/// moved to `sending` (`enqueueCampaignStart`). A waiting or running start
/// is kept; a delayed (scheduled) one is replaced so it runs now.
pub async fn enqueue_start(
	state: &AppState,
	campaign_id: &str,
	org_id: &str,
	api_key_id: Option<&str>,
) -> anyhow::Result<()> {
	state
		.jobs
		.enqueue_start(campaign_id, org_id, api_key_id, Duration::ZERO)
		.await
		.context("enqueue campaign start")
}

/// Start at `scheduled_at` (`scheduleCampaignStart`; past times start at
/// once). Replaces a delayed start, so rescheduling (and the last editor's
/// key) wins.
pub async fn schedule_start(
	state: &AppState,
	campaign_id: &str,
	org_id: &str,
	scheduled_at: DateTime<Utc>,
	api_key_id: Option<&str>,
) -> anyhow::Result<()> {
	let delay = (scheduled_at - Utc::now()).to_std().unwrap_or_default();
	state
		.jobs
		.enqueue_start(campaign_id, org_id, api_key_id, delay)
		.await
		.context("schedule campaign start")
}

/// `cancelCampaignJobs`: remove the campaign's idle jobs. A running job is
/// not interrupted; it re-checks the campaign before every send.
pub async fn cancel_jobs(state: &AppState, campaign_id: &str) -> anyhow::Result<()> {
	state
		.jobs
		.cancel_jobs(campaign_id)
		.await
		.context("cancel campaign jobs")
}

/// Unschedule: drop the pending start (and any idle batch; a draft must
/// never send). The caller flips the campaign back to `draft`.
pub async fn cancel_start(
	state: &AppState,
	campaign_id: &str,
	_org_id: &str,
) -> anyhow::Result<()> {
	cancel_jobs(state, campaign_id).await
}

/// Cancel a `scheduled` or `sending` campaign of `org_id`: status first,
/// then pending (and stale `sending`) recipients are skipped and counted in
/// `skipped_count`, in one transaction; then its idle jobs are removed.
/// Returns how many recipients were skipped, or `None` when the campaign was
/// not cancellable (re-read it and answer 409).
pub async fn cancel(
	state: &AppState,
	campaign_id: &str,
	org_id: &str,
) -> anyhow::Result<Option<u64>> {
	let skipped = claim::cancel_campaign(&state.db, campaign_id, org_id)
		.await
		.context("cancel campaign")?;
	if skipped.is_some()
		&& let Err(error) = cancel_jobs(state, campaign_id).await
	{
		// Harmless: a leftover job finds the campaign cancelled and stops.
		tracing::warn!(
			campaign_id,
			error = format!("{error:#}"),
			"cancel: jobs not removed"
		);
	}
	Ok(skipped)
}

/// Resume a `sending` campaign whose loop stopped (`resumeCampaignSend`).
/// The caller checks status and scope first.
pub async fn resume(
	state: &AppState,
	campaign_id: &str,
	org_id: &str,
	api_key_id: Option<&str>,
) -> anyhow::Result<()> {
	dispatch::resume(
		state,
		&CampaignJob {
			campaign_id: campaign_id.to_string(),
			organization_id: org_id.to_string(),
			api_key_id: api_key_id.filter(|k| !k.is_empty()).map(str::to_string),
		},
	)
	.await
}

/// `previewAudienceCount`: validate the audience without freezing it and
/// store its current size in `recipient_count`. `Invalid` / `Empty` map to
/// `CampaignErrors.invalidAudience` / `emptyAudience`.
pub async fn preview_audience_count(
	state: &AppState,
	campaign_id: &str,
	org_id: &str,
) -> Result<i64, AudienceError> {
	let campaign = model::load_campaign(&state.db, campaign_id)
		.await?
		.filter(|c| c.organization_id == org_id && !c.deleted)
		.ok_or_else(|| AudienceError::Invalid("Campaign not found in this organization.".into()))?;
	snapshot::preview_count(&state.db, &campaign).await
}

/// A test send (`POST /v1/{id}/test`). The caller loads the campaign
/// (org- and scope-checked), validates `to` and the sender domain.
pub struct TestSend<'a> {
	pub organization_id: &'a str,
	pub user_id: &'a str,
	pub campaign_id: &'a str,
	pub subject: &'a str,
	pub from_name: &'a str,
	pub from_email: &'a str,
	pub reply_to: Option<&'a str>,
	pub content_html: &'a str,
	pub to: &'a str,
	/// Caller-supplied merge values; they override the defaults.
	pub variables: Option<&'a serde_json::Map<String, serde_json::Value>>,
	/// The caller's API key, so mail enforces its scope on the test send.
	pub api_key_id: Option<&'a str>,
}

/// Sends a test email; map an error to `CampaignErrors.testFailed(err.message())`.
pub async fn send_test(state: &AppState, test: &TestSend<'_>) -> Result<(), MailError> {
	let mut vars: Vars = interpolate::merge_vars(test.to, Some("there"), Some(""), None);
	if let Some(extra) = test.variables {
		interpolate::extend_with_json(&mut vars, extra);
	}
	let html = interpolate::interpolate(test.content_html, &vars, true);
	let subject = interpolate::interpolate(test.subject, &vars, false);
	let text = Some(audience::html_to_text(&html))
		.filter(|t| !t.is_empty())
		.unwrap_or_else(|| subject.clone());
	let name: String = test
		.from_name
		.chars()
		.map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
		.collect();
	let body = mail::MailBody {
		from: format!("{name} <{}>", test.from_email),
		to: test.to.to_string(),
		subject,
		html,
		text,
		tags: vec![
			mail::Tag {
				name: "campaign",
				value: test.campaign_id.to_string(),
			},
			mail::Tag {
				name: "test",
				value: "true".into(),
			},
		],
		reply_to: test.reply_to.filter(|r| !r.is_empty()).map(str::to_string),
		headers: None,
		template: None,
	};
	mail::send(
		&state.http,
		&state.config.mail_send_url(),
		&state.config.internal_secret,
		&MailAuth {
			organization_id: test.organization_id,
			user_id: test.user_id,
			api_key_id: test.api_key_id,
			idempotency_key: None,
		},
		&body,
	)
	.await
	.map(|_| ())
}

/// The background half of the service: the BullMQ worker, the reconciler
/// and the NATS subscribers.
pub struct Workers {
	worker: Arc<Mutex<Option<WorkerHandle>>>,
	starter: JoinHandle<()>,
	reconciler: JoinHandle<()>,
	subscribers: Vec<JoinHandle<()>>,
}

impl Workers {
	/// Stops taking jobs and waits for in-flight ones (a batch stops at the
	/// next recipient once shutdown fired and queues its successor; anything
	/// cut off is safe to rerun), then stops the background tasks.
	pub async fn join(self) {
		self.starter.abort();
		if let Some(handle) = self.worker.lock().await.take() {
			handle.shutdown().await;
		}
		self.reconciler.abort();
		for handle in self.subscribers {
			handle.abort();
		}
	}
}

/// Starts the BullMQ worker (`startCampaignWorker`): concurrency 3, the
/// default 30 s lock (renewed while a batch runs) and stalled-job recovery.
/// Finished jobs are trimmed natively by their `removeOnComplete` /
/// `removeOnFail` (TS's counts, also the worker's fallback). Stopped by
/// [`Workers::join`], not by the shutdown signal, so in-flight batches get
/// the grace after the server stopped taking requests.
pub async fn start_worker(state: AppState) -> BullmqResult<WorkerHandle> {
	let config = WorkerConfig {
		concurrency: queue::WORKER_CONCURRENCY,
		stop_on_shutdown_signal: false,
		..WorkerConfig::default()
	};
	let conn = state.jobs.connection().clone();
	let name = state.jobs.name().to_string();
	// Failed attempts are logged by the wrapper (job id and error).
	jobs::spawn_worker(
		&conn,
		&name,
		config,
		move |_job, data: serde_json::Value, _cancel| {
			let state = state.clone();
			async move {
				worker::handle(&state, data)
					.await
					.map_err(|error| jobs::HandlerError::from(format!("{error:#}")))
			}
		},
	)
	.await
}

/// Starts the engine. `shutdown` resolving stops the reconciler (pass
/// `reloop_service::shutdown::wait()`); [`Workers::join`] stops the worker.
/// Never fails: while Redis is down the worker start is retried in the
/// background.
pub async fn spawn_workers(
	state: AppState,
	shutdown: impl Future<Output = ()> + Send + 'static,
) -> Workers {
	let subscribers = subscribers::spawn(&state.bus, &state.db);

	let worker: Arc<Mutex<Option<WorkerHandle>>> = Arc::new(Mutex::new(None));
	let starter = tokio::spawn({
		let state = state.clone();
		let slot = worker.clone();
		async move {
			let mut backoff = Duration::from_secs(1);
			loop {
				let started = start_worker(state.clone()).await;
				match started {
					Ok(handle) => {
						tracing::info!("campaign worker started");
						*slot.lock().await = Some(handle);
						return;
					}
					Err(error) => {
						tracing::warn!(error = %error, retry_in_s = backoff.as_secs(), "campaign worker start failed");
						tokio::time::sleep(backoff).await;
						backoff = (backoff * 2).min(Duration::from_secs(30));
					}
				}
			}
		}
	});

	let reconciler = tokio::spawn({
		let state = state.clone();
		let mut shutdown = Box::pin(shutdown);
		async move {
			loop {
				match worker::reconcile(&state).await {
					Ok(done) if done != worker::Reconciled::default() => {
						tracing::info!(
							starts = done.starts,
							batches = done.batches,
							"campaigns re-queued"
						);
					}
					Ok(_) => {}
					Err(error) => {
						tracing::warn!(error = format!("{error:#}"), "campaign reconcile failed");
					}
				}
				tokio::select! {
					_ = &mut shutdown => break,
					_ = tokio::time::sleep(worker::RECONCILE_INTERVAL) => {}
				}
			}
		}
	});

	Workers {
		worker,
		starter,
		reconciler,
		subscribers,
	}
}
