//! Pending delivery sweeper (`queues/webhook-delivery.sweeper.ts`).
//!
//! A delivery row is inserted first and queued second (by the dispatcher,
//! or via `webhook.delivery.enqueue` for a manual replay), so a crash, Redis
//! outage or lost bus message in between leaves a `pending` row nobody will
//! ever attempt. Every minute this queues never-attempted `pending` rows of
//! live webhooks that are 2 min to 24 h old, are due (not held back for the
//! endpoint's rate limit) and have no BullMQ job.
//!
//! Safe on every replica at once (and next to the TS sweeper): the job id is
//! the delivery id, so a second add for the same row is a no-op.

use std::time::Duration;

use chrono::NaiveDateTime;

use super::{Deps, enqueue::clamp_webhook_attempts, store};

/// Rows checked per pass; the next pass picks up the rest.
pub const WEBHOOK_SWEEP_BATCH: i64 = 200;
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);
/// Younger rows are still on their way through the bus.
pub const WEBHOOK_SWEEP_MIN_AGE: chrono::Duration = chrono::Duration::minutes(2);
/// Older rows are left alone so a first run (or a long outage) doesn't fire
/// days-old events at customers. Matches the enqueue stream's max age.
pub const WEBHOOK_SWEEP_MAX_AGE: chrono::Duration = chrono::Duration::hours(24);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepResult {
	pub checked: usize,
	pub queued: usize,
	/// Where the next pass continues when this one filled its batch, so rows
	/// that still have a job (a backed-up queue) can't starve newer ones.
	pub cursor: Option<NaiveDateTime>,
}

/// One pass. `after` is the previous pass's cursor; `organization_id`
/// limits the pass to one organization (tests only).
pub async fn sweep_once(
	deps: &Deps,
	now: NaiveDateTime,
	after: Option<NaiveDateTime>,
	organization_id: Option<&str>,
) -> anyhow::Result<SweepResult> {
	let created_before = now - WEBHOOK_SWEEP_MIN_AGE;
	let oldest = now - WEBHOOK_SWEEP_MAX_AGE;
	let created_after = after.map_or(oldest, |after| after.max(oldest));
	let rows = store::sweep_candidates(
		&deps.db,
		created_after,
		created_before,
		now,
		WEBHOOK_SWEEP_BATCH,
		organization_id,
	)
	.await?;

	let mut queued = 0;
	let mut stalled = false;
	for row in &rows {
		let attempt = async {
			if deps.queue.job_exists(&row.id).await? {
				return anyhow::Ok(false);
			}
			deps.queue
				.enqueue(
					&row.id,
					clamp_webhook_attempts(f64::from(row.max_attempts)),
					0,
				)
				.await?;
			anyhow::Ok(true)
		};
		match attempt.await {
			Ok(true) => queued += 1,
			Ok(false) => {}
			Err(error) => {
				tracing::error!(delivery_id = %row.id, error = format!("{error:#}"), "sweeper couldn't queue webhook delivery");
				// Redis is likely down; the next pass starts over.
				stalled = true;
				break;
			}
		}
	}
	if queued > 0 {
		tracing::info!(checked = rows.len(), queued, "webhook delivery sweep");
	}
	let cursor = (!stalled && rows.len() as i64 == WEBHOOK_SWEEP_BATCH)
		.then(|| rows.last().map(|row| row.created_at))
		.flatten();
	Ok(SweepResult {
		checked: rows.len(),
		queued,
		cursor,
	})
}

/// Runs [`sweep_once`] every minute until shutdown; passes never overlap.
pub async fn run(deps: Deps) {
	let mut tick = tokio::time::interval(SWEEP_INTERVAL);
	tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
	// The first tick fires at once; skip it like setInterval does.
	tick.tick().await;
	let mut after = None;
	loop {
		tokio::select! {
			_ = tick.tick() => {}
			_ = reloop_service::shutdown::wait() => return,
		}
		match sweep_once(&deps, store::now_ms(), after, None).await {
			Ok(result) => after = result.cursor,
			Err(error) => {
				tracing::error!(
					error = format!("{error:#}"),
					"webhook delivery sweep failed"
				)
			}
		}
	}
}
