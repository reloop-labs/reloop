//! The send loop (`lib/campaign/dispatch.ts`): start a campaign (move it to
//! `sending`, snapshot the audience) and send it batch by batch.

use std::time::Duration;

use super::{
	batch::{BATCH_SIZE, Pause, next_batch_delay},
	claim::{self, now, truncate_error},
	complete::{maybe_complete, progress},
	model::{RecipientRow, SendCampaign},
	recipient::{BatchContext, Outcome, send_recipient},
	snapshot::{AudienceError, Snapshot, snapshot},
};
use crate::state::AppState;

/// How early a start job may fire relative to `scheduled_at` (clock skew).
/// TS dropped an early start; here it waits for the scheduled time.
const SCHEDULE_EARLY_TOLERANCE: chrono::Duration = chrono::Duration::seconds(60);

/// Who a job acts for: the campaign, its organization (checked against the
/// row) and the launching API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampaignJob {
	pub campaign_id: String,
	pub organization_id: String,
	pub api_key_id: Option<String>,
}

/// What the start step did.
#[derive(Debug, PartialEq, Eq)]
pub enum Started {
	/// Snapshot ready; the caller queues batch 0.
	Sending,
	/// Not startable: draft (unscheduled), cancelled, sent, deleted or in
	/// another organization. A leftover job must never send it.
	Rejected,
	/// Scheduled for later than the tolerance (a stale start job): dropped,
	/// as in TS. The reconciler re-queues a start at the scheduled time if
	/// no other start job exists.
	TooEarly,
	/// The audience is empty or invalid; the campaign went back to `draft`
	/// with `last_error` set.
	AudienceFailed,
}

/// `startCampaignSend`.
pub async fn start(state: &AppState, job: &CampaignJob) -> anyhow::Result<Started> {
	let now = now();
	// `draft` is deliberately not accepted: "send now" moves the campaign
	// to `sending` before queuing, so a draft means it was unscheduled.
	let campaign: Option<SendCampaign> = sqlx::query_as(
		"UPDATE campaign SET status = 'sending', started_at = coalesce(started_at, $3), updated_at = $3
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL
		   AND (status = 'sending' OR (status = 'scheduled' AND scheduled_at <= $4))
		 RETURNING id, organization_id, user_id, status::text AS status, subject, from_name,
		   from_email, reply_to, audience_type::text AS audience_type, audience_target_id,
		   template_id, content_html, deleted_at IS NOT NULL AS deleted",
	)
	.bind(&job.campaign_id)
	.bind(&job.organization_id)
	.bind(now)
	.bind(now + SCHEDULE_EARLY_TOLERANCE)
	.fetch_optional(&state.db)
	.await?;

	let Some(campaign) = campaign else {
		let scheduled: Option<bool> = sqlx::query_scalar(
			"SELECT true FROM campaign
			 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL AND status = 'scheduled'",
		)
		.bind(&job.campaign_id)
		.bind(&job.organization_id)
		.fetch_optional(&state.db)
		.await?;
		return Ok(if scheduled.is_some() {
			Started::TooEarly
		} else {
			Started::Rejected
		});
	};

	match snapshot(&state.db, &campaign).await {
		Ok(Snapshot::Ready) => {}
		Ok(Snapshot::Stopped) => return Ok(Started::Rejected),
		Err(AudienceError::Internal(error)) => return Err(error),
		Err(error) => {
			// Permanent: retrying can't help. Back to draft (guarded: a
			// cancel meanwhile stays cancelled) so it can be fixed and resent.
			// TS went back to `scheduled` with a past time; with the
			// reconciler that would retry every minute.
			sqlx::query(
				"UPDATE campaign SET status = 'draft', scheduled_at = NULL, last_error = $2, updated_at = $3
				 WHERE id = $1 AND status = 'sending'
				   AND NOT EXISTS (SELECT 1 FROM campaign_recipient WHERE campaign_id = $1)",
			)
			.bind(&campaign.id)
			.bind(truncate_error(&error.to_string()))
			.bind(now)
			.execute(&state.db)
			.await?;
			tracing::warn!(campaign_id = campaign.id, error = %error, "campaign start failed");
			return Ok(Started::AudienceFailed);
		}
	}

	Ok(Started::Sending)
}

/// What one batch run decided.
#[derive(Debug, PartialEq, Eq)]
pub enum BatchResult {
	/// Nothing left to do for this job: the campaign completed or stopped.
	Done,
	/// Run the next batch after this long.
	Next(Duration),
}

async fn by_ids(
	db: &sqlx::PgPool,
	campaign_id: &str,
	ids: &[String],
) -> sqlx::Result<Vec<RecipientRow>> {
	sqlx::query_as(
		"SELECT id, email, contact_id FROM campaign_recipient
		 WHERE campaign_id = $1 AND id = ANY($2) AND status = 'pending'
		 ORDER BY created_at, id",
	)
	.bind(campaign_id)
	.bind(ids)
	.fetch_all(db)
	.await
}

async fn next_pending(db: &sqlx::PgPool, campaign_id: &str) -> sqlx::Result<Vec<RecipientRow>> {
	sqlx::query_as(
		"SELECT id, email, contact_id FROM campaign_recipient
		 WHERE campaign_id = $1 AND status = 'pending'
		 ORDER BY created_at, id LIMIT $2",
	)
	.bind(campaign_id)
	.bind(BATCH_SIZE)
	.fetch_all(db)
	.await
}

/// After a batch: complete the campaign, or come back later.
async fn finish_batch(state: &AppState, campaign_id: &str) -> sqlx::Result<BatchResult> {
	if maybe_complete(&state.db, campaign_id).await? {
		return Ok(BatchResult::Done);
	}
	let progress = progress(&state.db, campaign_id).await?;
	if !progress.any {
		// No snapshot (should not happen once started): let the reconciler
		// re-run the start rather than spin here.
		return Ok(BatchResult::Done);
	}
	// Pending rows, or fresh `sending` rows another worker may still finish
	// (or that go stale and are reclaimed): look again after a window.
	Ok(if progress.unfinished {
		BatchResult::Next(next_batch_delay(Pause::Window))
	} else {
		BatchResult::Done
	})
}

/// `sendCampaignBatch`: up to [`BATCH_SIZE`] recipients, one at a time.
///
/// `recipient_ids` is a legacy fan-out job's frozen list (TS still reads
/// it); otherwise the next pending rows are taken in `(created_at, id)`
/// order. Either way only rows of this campaign are considered.
pub async fn run_batch(
	state: &AppState,
	job: &CampaignJob,
	recipient_ids: Option<&[String]>,
) -> anyhow::Result<BatchResult> {
	let Some(campaign) = super::model::load_campaign(&state.db, &job.campaign_id).await? else {
		return Ok(BatchResult::Done);
	};
	if !campaign.is_sending() || campaign.organization_id != job.organization_id {
		return Ok(BatchResult::Done);
	}

	let recipients = match recipient_ids.filter(|ids| !ids.is_empty()) {
		Some(ids) => by_ids(&state.db, &campaign.id, ids).await?,
		None => {
			// A crashed worker can leave recipients in `sending`. Only rows
			// stale long enough that no send can still be in flight are
			// reclaimed; the resend reuses the Idempotency-Key regardless.
			claim::reclaim_stale_sending(&state.db, &campaign.id).await?;
			next_pending(&state.db, &campaign.id).await?
		}
	};
	if recipients.is_empty() {
		return Ok(finish_batch(state, &campaign.id).await?);
	}

	let batch = BatchContext::new(&campaign, job.api_key_id.as_deref());
	for recipient in &recipients {
		if reloop_service::shutdown::is_triggered() {
			// Stop at a safe point; continue after the restart.
			return Ok(BatchResult::Next(next_batch_delay(Pause::Window)));
		}
		match send_recipient(state, &batch, recipient).await? {
			Outcome::QuotaExceeded => {
				return Ok(BatchResult::Next(next_batch_delay(Pause::Quota)));
			}
			Outcome::RateLimited {
				retry_after_seconds,
			} => {
				return Ok(BatchResult::Next(next_batch_delay(Pause::RateLimited {
					retry_after_seconds,
				})));
			}
			Outcome::Sent | Outcome::Skipped | Outcome::Failed | Outcome::Ignored => {}
		}
	}

	Ok(finish_batch(state, &campaign.id).await?)
}

/// `resumeCampaignSend`: re-queue a `sending` campaign whose loop stopped.
/// Only `pending` recipients are sent, so nobody gets it twice. No-op when
/// a batch is already queued; completes the campaign when nothing is left;
/// re-runs the start when the snapshot was never taken.
pub async fn resume(state: &AppState, job: &CampaignJob) -> anyhow::Result<()> {
	let key = job.api_key_id.as_deref();
	let progress = progress(&state.db, &job.campaign_id).await?;
	if !progress.any {
		// No snapshot: the start job was lost before it ran. Re-run it.
		return state
			.jobs
			.enqueue_start(&job.campaign_id, &job.organization_id, key, Duration::ZERO)
			.await;
	}
	if !progress.unfinished {
		maybe_complete(&state.db, &job.campaign_id).await?;
		return Ok(());
	}
	if state.jobs.has_queued_send(&job.campaign_id).await? {
		return Ok(());
	}
	state
		.jobs
		.enqueue_batch(
			&job.campaign_id,
			&job.organization_id,
			0,
			key,
			Duration::ZERO,
		)
		.await
}
