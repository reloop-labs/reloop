//! The `campaign-send` job handler (`queues/campaign.worker.ts`) and the
//! reconciler that re-derives missing jobs from Postgres.

use std::time::Duration;

use chrono::NaiveDateTime;
use serde_json::Value;

use super::{
	claim::now,
	dispatch::{self, BatchResult, CampaignJob, Started},
	queue::CampaignJobData,
};
use crate::state::AppState;

/// How often the reconciler sweeps. It lists the queue's live job ids,
/// so it runs far less often than the workers poll.
pub const RECONCILE_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// Campaigns changed this recently are left alone: a route (TS or Rust)
/// may be between its status update and its enqueue.
const RECONCILE_SETTLE: chrono::Duration = chrono::Duration::seconds(60);
/// Campaigns looked at per sweep (the next sweep picks up the rest).
const RECONCILE_LIMIT: i64 = 500;

/// Runs one job. `Err` is retried by BullMQ (attempts 5, exponential from
/// 2 s), exactly as a thrown error in the TS worker.
pub async fn handle(state: &AppState, data: Value) -> anyhow::Result<()> {
	let data: CampaignJobData = match serde_json::from_value(data) {
		Ok(data) => data,
		Err(error) => {
			// Retrying can't fix it; complete so it doesn't loop.
			tracing::error!(error = %error, "campaign job data does not decode; dropped");
			return Ok(());
		}
	};
	match data {
		CampaignJobData::StartCampaign {
			campaign_id,
			organization_id,
			api_key_id,
		} => {
			let job = CampaignJob {
				campaign_id,
				organization_id,
				api_key_id,
			};
			match dispatch::start(state, &job).await? {
				Started::Sending => {
					if !state.jobs.has_queued_send(&job.campaign_id).await? {
						state
							.jobs
							.enqueue_batch(
								&job.campaign_id,
								&job.organization_id,
								0,
								job.api_key_id.as_deref(),
								Duration::ZERO,
							)
							.await?;
					}
				}
				Started::TooEarly => {
					tracing::warn!(
						campaign_id = job.campaign_id,
						"start job fired before its schedule; dropped"
					);
				}
				Started::Rejected | Started::AudienceFailed => {}
			}
			Ok(())
		}
		CampaignJobData::SendBatch {
			campaign_id,
			organization_id,
			batch_index,
			api_key_id,
			recipient_ids,
		} => {
			let job = CampaignJob {
				campaign_id,
				organization_id,
				api_key_id,
			};
			match dispatch::run_batch(state, &job, recipient_ids.as_deref()).await? {
				BatchResult::Next(delay) => {
					state
						.jobs
						.enqueue_batch(
							&job.campaign_id,
							&job.organization_id,
							batch_index.saturating_add(1),
							job.api_key_id.as_deref(),
							delay,
						)
						.await
				}
				BatchResult::Done => Ok(()),
			}
		}
	}
}

/// What one sweep queued.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Reconciled {
	pub starts: u64,
	pub batches: u64,
}

/// Re-queue every campaign that should be moving but has no live job:
/// `scheduled` ones get a start at their time, `sending` ones are resumed
/// (a start when the snapshot is missing, else batch 0). It covers a lost
/// enqueue, a Redis flush, a chain that broke after five failed attempts,
/// and jobs whose data does not decode (failed at once; the campaign is
/// then re-queued here). Every replica, and the TS
/// workers, may run alongside: enqueues are deduplicated by job id, and
/// double processing is harmless because recipients are claimed in Postgres.
///
/// A re-queued job carries no API key (the key lives only in job data), so
/// those sends reach mail unscoped, as every TS start job's sends did. The
/// from address was checked against the key's scope at launch.
pub async fn reconcile(state: &AppState) -> anyhow::Result<Reconciled> {
	let settled = now() - RECONCILE_SETTLE;
	let rows: Vec<(String, String, String, Option<NaiveDateTime>)> = sqlx::query_as(
		"SELECT id, organization_id, status::text, scheduled_at
		 FROM campaign
		 WHERE status IN ('scheduled', 'sending') AND deleted_at IS NULL AND updated_at < $1
		 ORDER BY updated_at
		 LIMIT $2",
	)
	.bind(settled)
	.bind(RECONCILE_LIMIT)
	.fetch_all(&state.db)
	.await?;

	let mut out = Reconciled::default();
	for (id, org, status, scheduled_at) in rows {
		if state.jobs.has_live_start(&id).await? {
			continue;
		}
		if status == "scheduled" {
			let delay = scheduled_at
				.and_then(|at| (at - now()).to_std().ok())
				.unwrap_or_default();
			state.jobs.enqueue_start(&id, &org, None, delay).await?;
			tracing::warn!(
				campaign_id = id,
				"scheduled campaign had no start job; re-queued"
			);
			out.starts += 1;
			continue;
		}
		if state.jobs.has_queued_send(&id).await? {
			continue;
		}
		let job = CampaignJob {
			campaign_id: id.clone(),
			organization_id: org,
			api_key_id: None,
		};
		dispatch::resume(state, &job).await?;
		tracing::warn!(
			campaign_id = id,
			"sending campaign had no queued job; resumed"
		);
		out.batches += 1;
	}
	Ok(out)
}
