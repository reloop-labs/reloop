//! `cleanup-old-logs`: deletes audit logs (`activity_log`) older than 100
//! days, every day at 00:00 UTC.
//!
//! The rows go in batches so no single statement holds locks on a large part
//! of the table. `activity_log.created_at` has no index of its own, so each
//! batch scans for old rows.

use chrono::Duration;
use sqlx::PgPool;

use crate::js::now_ms;

pub const NAME: &str = "cleanup-old-logs";
pub const PATTERN: &str = "0 0 * * *";
pub const RETENTION_DAYS: i64 = 100;
const BATCH_SIZE: i64 = 5000;

/// `cleanupOldLogs(days)`: deletes rows created before `now - days` (at
/// least 1 day). Returns the number of rows deleted.
pub async fn cleanup_old_logs(db: &PgPool, days: i64) -> anyhow::Result<u64> {
	cleanup_old_logs_in(db, days, None).await
}

/// [`cleanup_old_logs`], optionally limited to one organization (tests).
pub(crate) async fn cleanup_old_logs_in(
	db: &PgPool,
	days: i64,
	organization_id: Option<&str>,
) -> anyhow::Result<u64> {
	let safe_days = days.max(1);
	let cutoff = now_ms() - Duration::days(safe_days);
	let mut deleted = 0;
	loop {
		let batch = sqlx::query(
			"DELETE FROM activity_log WHERE id IN (
				SELECT id FROM activity_log
				WHERE created_at < $1 AND ($3::text IS NULL OR organization_id = $3)
				LIMIT $2
			)",
		)
		.bind(cutoff)
		.bind(BATCH_SIZE)
		.bind(organization_id)
		.execute(db)
		.await?
		.rows_affected();
		deleted += batch;
		if batch < BATCH_SIZE as u64 {
			return Ok(deleted);
		}
	}
}

pub async fn run(db: PgPool) -> anyhow::Result<()> {
	tracing::info!("[Cron] Starting daily log cleanup...");
	match cleanup_old_logs(&db, RETENTION_DAYS).await {
		Ok(deleted) => {
			tracing::info!(
				deleted,
				"[Cron] Log cleanup command issued successfully ({RETENTION_DAYS} days retention)."
			);
			Ok(())
		}
		Err(error) => {
			tracing::error!(error = format!("{error:#}"), "[Cron] Log cleanup failed");
			Err(error.context("log cleanup failed"))
		}
	}
}
