//! `email-retention`: sent-email retention.
//!
//! Deletes `email_log` rows (and, by cascade, their `email_event` rows)
//! older than the organization's plan `data_retention_days` (45 when the
//! org has no plan row), daily at 02:00 UTC.
//!
//! Kept on purpose:
//!  - Logs linked to inbox thread messages (mailbox conversations).
//!  - `email_send` billing rows (their `email_log_id` is cleared, not deleted).
//!  - Contacts and suppressions, which live in other tables.
//!
//! `EMAIL_RETENTION_MODE`: "dry-run" (default) only reports, "enforce"
//! deletes, "off" skips.

use sqlx::PgPool;

pub const NAME: &str = "email-retention";
pub const PATTERN: &str = "0 2 * * *";

/// Plan default; used when an organization has no plan row.
pub const DEFAULT_RETENTION_DAYS: i32 = 45;
const BATCH_SIZE: i64 = 1000;
/// Caps one run at 500k rows; the next day's run continues.
const MAX_BATCHES_PER_RUN: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
	Off,
	DryRun,
	Enforce,
}

/// `parseRetentionMode`.
pub fn parse_mode(value: Option<&str>) -> Mode {
	match value {
		Some("off") => Mode::Off,
		Some("enforce") => Mode::Enforce,
		_ => Mode::DryRun,
	}
}

/// `expiredCondition()` over `email_log e LEFT JOIN organization_plan p`.
///
/// The second `created_at` bound is implied by the first (every row's
/// retention is at least the smallest one) and only lets Postgres use
/// `email_log_idx_created_at` instead of scanning the table.
fn expired_condition() -> String {
	let default = DEFAULT_RETENTION_DAYS;
	format!(
		"e.created_at < now() - make_interval(days => coalesce(p.data_retention_days, {default}))
		 AND e.created_at < now() - make_interval(days => (
			SELECT least({default}, coalesce(min(data_retention_days), {default})) FROM organization_plan
		 ))
		 AND NOT EXISTS (SELECT 1 FROM thread_message tm WHERE tm.email_log_id = e.id)"
	)
}

/// `countExpiredEmailLogs`: expired logs per organization.
pub async fn count_expired(db: &PgPool) -> anyhow::Result<Vec<(String, i64)>> {
	Ok(sqlx::query_as(&format!(
		"SELECT e.organization_id, count(*)
		 FROM email_log e
		 LEFT JOIN organization_plan p ON p.organization_id = e.organization_id
		 WHERE {}
		 GROUP BY e.organization_id",
		expired_condition()
	))
	.fetch_all(db)
	.await?)
}

/// `deleteExpiredEmailLogs`: deletes expired logs in batches of 1000, at
/// most 500 batches. Returns the number of logs deleted.
pub async fn delete_expired(db: &PgPool) -> anyhow::Result<u64> {
	delete_expired_in(db, None).await
}

/// [`delete_expired`], optionally limited to one organization (tests).
pub(crate) async fn delete_expired_in(
	db: &PgPool,
	organization_id: Option<&str>,
) -> anyhow::Result<u64> {
	let select = format!(
		"SELECT e.id
		 FROM email_log e
		 LEFT JOIN organization_plan p ON p.organization_id = e.organization_id
		 WHERE {}
		   AND ($2::text IS NULL OR e.organization_id = $2)
		 LIMIT $1",
		expired_condition()
	);
	let mut deleted = 0u64;
	for _ in 0..MAX_BATCHES_PER_RUN {
		let ids: Vec<String> = sqlx::query_scalar(&select)
			.bind(BATCH_SIZE)
			.bind(organization_id)
			.fetch_all(db)
			.await?;
		if ids.is_empty() {
			break;
		}
		let selected = ids.len();

		let mut tx = db.begin().await?;
		// Lock the rows and re-check the thread link: a mailbox reply may have
		// linked one since the select (thread_message cascades on delete).
		let ids: Vec<String> = sqlx::query_scalar(
			"SELECT e.id FROM email_log e
			 WHERE e.id = ANY($1)
			   AND NOT EXISTS (SELECT 1 FROM thread_message tm WHERE tm.email_log_id = e.id)
			 FOR UPDATE",
		)
		.bind(&ids)
		.fetch_all(&mut *tx)
		.await?;
		// email_send has no ON DELETE action; keep the billing row, drop the link.
		sqlx::query("UPDATE email_send SET email_log_id = NULL WHERE email_log_id = ANY($1)")
			.bind(&ids)
			.execute(&mut *tx)
			.await?;
		let batch = sqlx::query("DELETE FROM email_log WHERE id = ANY($1)")
			.bind(&ids)
			.execute(&mut *tx)
			.await?
			.rows_affected();
		tx.commit().await?;

		deleted += batch;
		if (selected as i64) < BATCH_SIZE {
			break;
		}
	}
	Ok(deleted)
}

pub async fn run(db: PgPool, mode: Mode) -> anyhow::Result<()> {
	match mode {
		Mode::Off => Ok(()),
		Mode::DryRun => {
			let per_org = count_expired(&db).await.inspect_err(|error| {
				tracing::error!(
					error = format!("{error:#}"),
					"[Cron] Email retention failed"
				);
			})?;
			let total: i64 = per_org.iter().map(|(_, expired)| expired).sum();
			let per_org: Vec<_> = per_org
				.iter()
				.map(|(organization_id, expired)| {
					serde_json::json!({ "organizationId": organization_id, "expired": expired })
				})
				.collect();
			let organizations = per_org.len();
			tracing::info!(
				per_org = %serde_json::Value::Array(per_org),
				"[Cron] Email retention dry run: {total} sent-email logs past retention across {organizations} organizations. Nothing deleted."
			);
			Ok(())
		}
		Mode::Enforce => {
			let deleted = delete_expired(&db).await.inspect_err(|error| {
				tracing::error!(
					error = format!("{error:#}"),
					"[Cron] Email retention failed"
				);
			})?;
			tracing::info!(
				"[Cron] Email retention: deleted {deleted} sent-email logs past retention."
			);
			Ok(())
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_mode_like_ts() {
		assert_eq!(parse_mode(None), Mode::DryRun);
		assert_eq!(parse_mode(Some("")), Mode::DryRun);
		assert_eq!(parse_mode(Some("dry-run")), Mode::DryRun);
		assert_eq!(parse_mode(Some("ENFORCE")), Mode::DryRun);
		assert_eq!(parse_mode(Some("enforce")), Mode::Enforce);
		assert_eq!(parse_mode(Some("off")), Mode::Off);
	}
}
