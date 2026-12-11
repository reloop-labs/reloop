//! The automation sweeper (`queues/automation.sweeper.ts`). Postgres is the
//! source of truth for what still has to run; BullMQ only holds the timers.
//! This pass repairs the two ways they drift apart:
//!
//! 1. A step left `running` by a worker that died mid-step goes back to
//!    `pending`. Re-running it is safe: the claim admits one executor and the
//!    mail Idempotency-Key replays a send that already went out.
//! 2. A due `pending` step of an active run is (re)queued. The job id is per
//!    step run, so a step whose job is still waiting or delayed is left
//!    alone; one whose job was lost (Redis outage, enqueue failed after
//!    commit) gets a new job.
//!
//! Safe to run on every instance (TS and Rust) at once: both halves are
//! idempotent.

use std::{future::Future, time::Duration};

use chrono::NaiveDateTime;
use sqlx::PgPool;
use tokio::task::JoinHandle;

use super::{
	executor::{Deps, Enqueue},
	limits::{DUE_STEP_GRACE, STALE_RUNNING_STEP},
	queue::EnqueueStep,
	store,
};

/// Rows handled per pass; the next pass picks up the rest.
pub const SWEEP_BATCH: i64 = 500;
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SweepResult {
	pub reset: u64,
	pub queued: u64,
}

fn before(at: NaiveDateTime, by: Duration) -> NaiveDateTime {
	at - chrono::Duration::from_std(by).expect("small duration")
}

/// One pass at time `at`. `organization_id` limits it to one organization's
/// rows (tests only).
pub async fn sweep(
	db: &PgPool,
	enqueue: &dyn Enqueue,
	at: NaiveDateTime,
	organization_id: Option<&str>,
) -> sqlx::Result<SweepResult> {
	let reset = store::reset_stale(
		db,
		before(at, STALE_RUNNING_STEP),
		at,
		organization_id,
		SWEEP_BATCH,
	)
	.await?;
	let due =
		store::due_steps(db, before(at, DUE_STEP_GRACE), organization_id, SWEEP_BATCH).await?;
	let mut queued = 0;
	for row in due {
		let step = EnqueueStep {
			enrollment_id: row.enrollment_id,
			step_run_id: row.step_run_id,
			organization_id: row.organization_id,
			delay: Duration::ZERO,
		};
		if let Err(error) = enqueue.enqueue(&step).await {
			tracing::error!(
				step_run_id = %step.step_run_id,
				error = format!("{error:#}"),
				"sweeper couldn't queue automation step"
			);
			// Redis is likely down; the next pass tries again.
			break;
		}
		queued += 1;
	}
	if reset > 0 || queued > 0 {
		tracing::info!(reset, queued, "automation sweep");
	}
	Ok(SweepResult { reset, queued })
}

/// Runs [`sweep`] every [`SWEEP_INTERVAL`] (first pass one interval after
/// boot, as TS) until `shutdown` resolves. Passes never overlap.
pub fn spawn(
	db: PgPool,
	deps: Deps,
	shutdown: impl Future<Output = ()> + Send + 'static,
) -> JoinHandle<()> {
	tokio::spawn(async move {
		let mut shutdown = Box::pin(shutdown);
		loop {
			tokio::select! {
				_ = &mut shutdown => break,
				_ = tokio::time::sleep(SWEEP_INTERVAL) => {}
			}
			if let Err(error) = sweep(&db, deps.enqueue.as_ref(), store::now(), None).await {
				tracing::error!(error = %error, "automation sweep failed");
			}
		}
	})
}
