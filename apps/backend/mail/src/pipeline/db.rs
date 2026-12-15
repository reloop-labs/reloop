//! SQL for the pipeline: the idempotent replay lookup and freeing a failed
//! row's idempotency key (also used by step 4 when it loses the insert
//! race), and the `email_log` rows the resend endpoints read.

use chrono::NaiveDateTime;
use serde_json::Value;
use sqlx::PgPool;

/// `findIdempotentSend`'s columns (step 4 reads `id` and `status`).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct IdempotentRow {
	pub id: String,
	pub message_id: String,
	/// `email_status` enum as text.
	pub status: String,
	pub created_at: NaiveDateTime,
}

/// The row holding `(organization_id, idempotency_key)`, if any.
pub async fn find_by_idempotency_key(
	db: &PgPool,
	organization_id: &str,
	idempotency_key: &str,
) -> sqlx::Result<Option<IdempotentRow>> {
	sqlx::query_as(
		"SELECT id, message_id, status::text AS status, created_at FROM email_log \
		WHERE organization_id = $1 AND idempotency_key = $2 LIMIT 1",
	)
	.bind(organization_id)
	.bind(idempotency_key)
	.fetch_optional(db)
	.await
}

/// Frees a failed send's idempotency key (`releaseFailedIdempotencyKey`,
/// step 4's race handling); `updated_at` as drizzle's `$onUpdate` set it.
pub async fn clear_idempotency_key(db: &PgPool, email_log_id: &str) -> sqlx::Result<()> {
	sqlx::query("UPDATE email_log SET idempotency_key = NULL, updated_at = $2 WHERE id = $1")
		.bind(email_log_id)
		.bind(reloop_service::billing::now_millis())
		.execute(db)
		.await?;
	Ok(())
}

/// The `email_log` columns `resendEmailController` rebuilds the body from.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ResendSourceRow {
	pub from_name: Option<String>,
	pub from_email: String,
	pub to_emails: Value,
	pub cc_emails: Option<Value>,
	pub bcc_emails: Option<Value>,
	pub reply_to: Option<String>,
	pub subject: String,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub headers: Option<Value>,
	pub tags: Value,
	pub apikey_id: Option<String>,
	pub user_id: Option<String>,
}

/// The organization's email log row `email_id`.
pub async fn find_resend_source(
	db: &PgPool,
	email_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<ResendSourceRow>> {
	sqlx::query_as(
		"SELECT from_name, from_email, to_emails, cc_emails, bcc_emails, reply_to, subject, \
		text_body, html_body, headers, tags, apikey_id, user_id FROM email_log \
		WHERE id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(email_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// The columns the admin resend checks.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AdminResendRow {
	pub id: String,
	pub organization_id: String,
	pub user_id: Option<String>,
	pub status: String,
	pub attachments: Value,
}

/// Any organization's email log row `email_id` (platform admin).
pub async fn find_for_admin_resend(
	db: &PgPool,
	email_id: &str,
) -> sqlx::Result<Option<AdminResendRow>> {
	sqlx::query_as(
		"SELECT id, organization_id, user_id, status::text AS status, attachments FROM email_log \
		WHERE id = $1 LIMIT 1",
	)
	.bind(email_id)
	.fetch_optional(db)
	.await
}
