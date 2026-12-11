//! `lib/campaign/complete.ts`: a `sending` campaign becomes `sent` once it
//! has recipients and none is `pending` or `sending`.
//!
//! One guarded statement instead of TS's count-then-update. The existence
//! checks use `campaign_recipient_idx_campaign_status` and stop at the
//! first row, where TS counted every recipient (quadratic over a campaign,
//! since it ran after each send).

use sqlx::PgPool;

use super::claim::now;

/// Returns whether this call completed the campaign. Never marks a campaign
/// with no recipients `sent` (its snapshot hasn't run, or was lost).
pub async fn maybe_complete(db: &PgPool, campaign_id: &str) -> sqlx::Result<bool> {
	let now = now();
	let row = sqlx::query(
		"UPDATE campaign SET status = 'sent', sent_at = $2, updated_at = $2
		 WHERE id = $1 AND status = 'sending'
		   AND EXISTS (SELECT 1 FROM campaign_recipient WHERE campaign_id = $1)
		   AND NOT EXISTS (
			 SELECT 1 FROM campaign_recipient
			 WHERE campaign_id = $1 AND status IN ('pending', 'sending')
		   )
		 RETURNING id",
	)
	.bind(campaign_id)
	.bind(now)
	.fetch_optional(db)
	.await?;
	Ok(row.is_some())
}

/// Recipient counts the dispatcher branches on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
	pub any: bool,
	/// Some recipient is `pending` or `sending`.
	pub unfinished: bool,
}

pub async fn progress(db: &PgPool, campaign_id: &str) -> sqlx::Result<Progress> {
	let (any, unfinished): (bool, bool) = sqlx::query_as(
		"SELECT
		   EXISTS (SELECT 1 FROM campaign_recipient WHERE campaign_id = $1),
		   EXISTS (SELECT 1 FROM campaign_recipient
		           WHERE campaign_id = $1 AND status IN ('pending', 'sending'))",
	)
	.bind(campaign_id)
	.fetch_one(db)
	.await?;
	Ok(Progress { any, unfinished })
}
