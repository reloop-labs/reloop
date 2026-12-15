//! SQL for the guards: domain lookup (step 2), suppression rows and the
//! foreign-suppression mirror (step 2b), the rate limiter's quota header
//! reads (`organization_credits.credits_used`, `organization_plan.daily_email_limit`).

use chrono::NaiveDateTime;
use reloop_service::billing::{now_millis, truncate_millis};
use sqlx::PgPool;

use crate::models::{SENDING_DOMAIN_COLUMNS, SendingDomain};

// ─── Step 2 ──────────────────────────────────────────────────────────────

/// The organization's live domain named `domain_name`.
pub async fn find_sending_domain(
	db: &PgPool,
	organization_id: &str,
	domain_name: &str,
) -> sqlx::Result<Option<SendingDomain>> {
	sqlx::query_as::<_, SendingDomain>(&format!(
		"SELECT {SENDING_DOMAIN_COLUMNS} FROM domain \
		 WHERE organization_id = $1 AND domain = $2 AND deleted_at IS NULL LIMIT 1"
	))
	.bind(organization_id)
	.bind(domain_name)
	.fetch_optional(db)
	.await
}

// ─── Step 2b ─────────────────────────────────────────────────────────────

/// `contactEmailMatches`: contact rows for these (already lowercased)
/// addresses regardless of how the address was stored. Served by the
/// `contact_idx_lower_email` expression index.
pub const CONTACT_EMAIL_MATCHES: &str = "lower(email) = ANY($1)";

/// One `contact` row of the suppression lookup. Timestamps are truncated to
/// milliseconds, as a JS `Date` holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuppressionRow {
	pub email: String,
	pub organization_id: String,
	pub status: String,
	pub suppression_reason: Option<String>,
	pub suppressed_at: Option<NaiveDateTime>,
	pub updated_at: NaiveDateTime,
	pub unsuppressed_at: Option<NaiveDateTime>,
}

type SuppressionTuple = (
	String,
	String,
	String,
	Option<String>,
	Option<NaiveDateTime>,
	NaiveDateTime,
	Option<NaiveDateTime>,
);

/// Platform-wide suppressed rows for `emails`, plus the sending org's own
/// override rows (`unsuppressed_at` set).
pub async fn suppression_rows(
	db: &PgPool,
	emails: &[String],
	organization_id: &str,
) -> sqlx::Result<Vec<SuppressionRow>> {
	let rows: Vec<SuppressionTuple> = sqlx::query_as(&format!(
		"SELECT email, organization_id, status::text, suppression_reason::text, \
		 suppressed_at, updated_at, unsuppressed_at FROM contact \
		 WHERE {CONTACT_EMAIL_MATCHES} AND ( \
		 (status IN ('blocked') OR suppression_reason IS NOT NULL) \
		 OR (organization_id = $2 AND unsuppressed_at IS NOT NULL))"
	))
	.bind(emails)
	.bind(organization_id)
	.fetch_all(db)
	.await?;
	Ok(rows
		.into_iter()
		.map(
			|(
				email,
				organization_id,
				status,
				suppression_reason,
				suppressed_at,
				updated_at,
				unsuppressed_at,
			)| {
				SuppressionRow {
					email,
					organization_id,
					status,
					suppression_reason,
					suppressed_at: suppressed_at.map(truncate_millis),
					updated_at: truncate_millis(updated_at),
					unsuppressed_at: unsuppressed_at.map(truncate_millis),
				}
			},
		)
		.collect())
}

/// `apikey.user_id` of an API key.
pub async fn api_key_user_id(db: &PgPool, api_key_id: &str) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar("SELECT user_id FROM apikey WHERE id = $1 LIMIT 1")
		.bind(api_key_id)
		.fetch_optional(db)
		.await
}

/// Upserts a blocked contact carrying another org's suppression into the
/// sending org (`mirrorForeignSuppressions`). On conflict only the
/// suppression fields are refreshed, as in TS (the status is left as is).
pub async fn mirror_suppression(
	db: &PgPool,
	email: &str,
	organization_id: &str,
	user_id: &str,
	reason: &str,
	suppressed_at: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"INSERT INTO contact (id, email, organization_id, user_id, status, suppression_reason, suppressed_at) \
		 VALUES ($1, $2, $3, $4, 'blocked', $5::suppression_reason, $6) \
		 ON CONFLICT (email, organization_id) DO UPDATE SET \
		 suppression_reason = $5::suppression_reason, suppressed_at = $6, deleted_at = NULL, updated_at = $7",
	)
	.bind(format!("con_{}", cuid2::create_id()))
	.bind(email)
	.bind(organization_id)
	.bind(user_id)
	.bind(reason)
	.bind(suppressed_at)
	.bind(now_millis())
	.execute(db)
	.await?;
	Ok(())
}

// ─── Rate limiter quota headers ──────────────────────────────────────────

/// `credits_used` of the organization's active credits row.
pub async fn monthly_credits_used(db: &PgPool, organization_id: &str) -> sqlx::Result<Option<i64>> {
	let used: Option<i32> = sqlx::query_scalar(
		"SELECT credits_used FROM organization_credits \
		 WHERE organization_id = $1 AND status = 'active' LIMIT 1",
	)
	.bind(organization_id)
	.fetch_optional(db)
	.await?;
	Ok(used.map(i64::from))
}

/// The plan row's `daily_email_limit`: `None` without a row,
/// `Some(None)` for a plan without a daily cap.
pub async fn plan_daily_email_limit(
	db: &PgPool,
	organization_id: &str,
) -> sqlx::Result<Option<Option<i64>>> {
	let row: Option<Option<i32>> = sqlx::query_scalar(
		"SELECT daily_email_limit FROM organization_plan WHERE organization_id = $1 LIMIT 1",
	)
	.bind(organization_id)
	.fetch_optional(db)
	.await?;
	Ok(row.map(|limit| limit.map(i64::from)))
}
