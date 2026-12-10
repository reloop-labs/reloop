//! `clear-reputation-suspects`, every 5 minutes.
//!
//! The reputation subscriber flags the org as suspect when it pauses a
//! domain, but the pause itself expires on its own. Clear the flag once no
//! pause is active so the admin badge doesn't outlive the cooldown. Only
//! flags the subscriber set are cleared; manual flags (other reason or
//! category) are left alone.

use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::{ingest::reputation::AUTO_REPUTATION_REASON_PREFIX, js::now_ms};

pub const NAME: &str = "clear-reputation-suspects";
pub const PATTERN: &str = "*/5 * * * *";

/// `clearExpiredReputationSuspects`: returns the ids of the orgs cleared.
/// One statement, so an org re-paused concurrently is either seen as paused
/// (kept) or flagged again by the subscriber after this commits.
pub async fn clear_expired_reputation_suspects(
	db: &PgPool,
	now: DateTime<Utc>,
) -> anyhow::Result<Vec<String>> {
	let now = now.naive_utc();
	Ok(sqlx::query_scalar(
		"UPDATE organization o SET
			is_suspect = false, suspect_reason = NULL, suspect_severity = NULL,
			suspect_category = NULL, suspect_updated_at = $1, updated_at = $1
		 WHERE o.is_suspect = true
		   AND o.suspect_category = 'reputation'
		   AND o.suspect_reason LIKE $2
		   AND NOT EXISTS (
			SELECT 1 FROM org_sending_block b
			WHERE b.organization_id = o.id
			  AND b.released_at IS NULL
			  AND b.expires_at > $1
		   )
		 RETURNING o.id",
	)
	.bind(now)
	.bind(format!("{AUTO_REPUTATION_REASON_PREFIX}%"))
	.fetch_all(db)
	.await?)
}

pub async fn run(db: PgPool) -> anyhow::Result<()> {
	let ids = clear_expired_reputation_suspects(&db, now_ms())
		.await
		.inspect_err(|error| {
			tracing::error!(
				error = format!("{error:#}"),
				"Failed to clear expired reputation suspect flags"
			);
		})?;
	if !ids.is_empty() {
		tracing::info!(
			organization_ids = ?ids,
			"Cleared reputation suspect flag on {} org(s) after cooldown",
			ids.len()
		);
	}
	Ok(())
}
