//! Every SQL query the suppressions routes run.
//!
//! "Suppressed" is the definition the mail service enforces platform-wide
//! at send time (step-2b-check-suppressions): blocked, or carrying a
//! suppression reason. Deleted contacts are kept on purpose: the send-time
//! check ignores `deleted_at`, so a deleted suppressed contact still blocks
//! the address.

use chrono::NaiveDateTime;
use sqlx::{FromRow, PgConnection, PgExecutor};

use super::models::{ReasonFilter, SuppressionItem};

/// `WHERE` shared by the count and the page. `$1` reason filter (NULL for
/// any; `blocked` means blocked without a system reason), `$2` the escaped
/// `ILIKE` pattern (NULL for no search).
const FILTER: &str = r#"(c.status = 'blocked' OR c.suppression_reason IS NOT NULL)
	AND (
		$1::text IS NULL
		OR ($1 = 'blocked' AND c.status = 'blocked' AND c.suppression_reason IS NULL)
		OR ($1 <> 'blocked' AND c.suppression_reason::text = $1)
	)
	AND ($2::text IS NULL OR c.email ILIKE $2 ESCAPE '\')"#;

pub async fn count<'e>(
	executor: impl PgExecutor<'e>,
	reason: Option<ReasonFilter>,
	pattern: Option<&str>,
) -> sqlx::Result<i64> {
	sqlx::query_scalar(&format!("SELECT count(*) FROM contact c WHERE {FILTER}"))
		.bind(reason.map(ReasonFilter::as_str))
		.bind(pattern)
		.fetch_one(executor)
		.await
}

pub async fn list<'e>(
	executor: impl PgExecutor<'e>,
	reason: Option<ReasonFilter>,
	pattern: Option<&str>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<SuppressionItem>> {
	sqlx::query_as(&format!(
		r#"SELECT c.id, c.email, c.status::text AS status,
			c.suppression_reason::text AS suppression_reason,
			c.suppressed_at, c.updated_at, c.organization_id,
			o.name AS organization_name
		FROM contact c
		JOIN organization o ON o.id = c.organization_id
		WHERE {FILTER}
		ORDER BY c.suppressed_at DESC NULLS LAST, c.updated_at DESC, c.id
		LIMIT $3 OFFSET $4"#
	))
	.bind(reason.map(ReasonFilter::as_str))
	.bind(pattern)
	.bind(limit)
	.bind(offset)
	.fetch_all(executor)
	.await
}

#[derive(Debug, Clone, FromRow)]
pub struct ContactRow {
	pub email: String,
	pub status: String,
	pub suppression_reason: Option<String>,
	pub organization_id: String,
}

pub async fn find_contact<'e>(
	executor: impl PgExecutor<'e>,
	contact_id: &str,
) -> sqlx::Result<Option<ContactRow>> {
	sqlx::query_as(
		r#"SELECT email, status::text AS status,
			suppression_reason::text AS suppression_reason, organization_id
		FROM contact WHERE id = $1"#,
	)
	.bind(contact_id)
	.fetch_optional(executor)
	.await
}

/// Clears the suppression of `contact_id` and of every other suppressed row
/// for the same address in the same organization only. Only a block is
/// lifted to `subscribed`; an unsubscribe is the person's own choice and
/// stays. `unsuppressed_at` lets this org send again even while another
/// org still has the address suppressed. Returns the cleared ids.
pub async fn clear_suppressions(
	conn: &mut PgConnection,
	organization_id: &str,
	contact_id: &str,
	email_lower: &str,
	now: NaiveDateTime,
) -> sqlx::Result<Vec<String>> {
	sqlx::query_scalar(
		r#"UPDATE contact SET
			status = CASE WHEN status = 'blocked' THEN 'subscribed'::contact_status ELSE status END,
			suppression_reason = NULL,
			suppressed_at = NULL,
			suppression_note = NULL,
			unsuppressed_at = $4,
			updated_at = $4
		WHERE organization_id = $1
			AND (
				id = $2
				OR (lower(email) = $3 AND (status = 'blocked' OR suppression_reason IS NOT NULL))
			)
		RETURNING id"#,
	)
	.bind(organization_id)
	.bind(contact_id)
	.bind(email_lower)
	.bind(now)
	.fetch_all(conn)
	.await
}
