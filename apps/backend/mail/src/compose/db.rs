//! SQL for compose: `email_log` insert/update (steps 4, 6, 7,
//! `rfc_message_id`), templates and versions, the recipient's contact,
//! `organization_plan.max_attachment_bytes`, `mailbox` lookup for the Sent
//! copy.
//!
//! Every `email_log` update also sets `updated_at`: drizzle's
//! `$onUpdate(() => new Date())` did that for each `db.update(emailLog)`.

use chrono::NaiveDateTime;
use serde_json::Value;
use sqlx::PgPool;

/// `organizationPlan.findFirst({ columns: { maxAttachmentBytes, planId } })`.
pub async fn org_attachment_limit(
	db: &PgPool,
	organization_id: &str,
) -> sqlx::Result<Option<(i32, String)>> {
	sqlx::query_as(
		"SELECT max_attachment_bytes, plan_id::text FROM organization_plan \
		 WHERE organization_id = $1 LIMIT 1",
	)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// The values step 4 inserts (drizzle omits `undefined`, so `None` columns
/// take NULL, which is also their default).
pub struct NewEmailLog<'a> {
	pub id: &'a str,
	pub message_id: &'a str,
	pub idempotency_key: Option<&'a str>,
	pub organization_id: &'a str,
	pub domain_id: &'a str,
	pub user_id: Option<&'a str>,
	pub apikey_id: Option<&'a str>,
	pub from_email: &'a str,
	pub from_name: &'a str,
	pub to_emails: Value,
	pub cc_emails: Option<Value>,
	pub bcc_emails: Option<Value>,
	pub reply_to: Option<&'a str>,
	pub subject: &'a str,
	pub text_body: Option<&'a str>,
	pub html_body: Option<&'a str>,
	pub attachments: Value,
	pub provider: &'a str,
	pub source: &'a str,
	pub tags: Value,
	pub size: i64,
}

/// `db.insert(emailLog).values({...}).returning({ id })`.
pub async fn insert_email_log(db: &PgPool, row: &NewEmailLog<'_>) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"INSERT INTO email_log (id, message_id, idempotency_key, organization_id, domain_id, \
		 user_id, apikey_id, from_email, from_name, to_emails, cc_emails, bcc_emails, reply_to, \
		 subject, text_body, html_body, attachments, status, provider, source, tags, size) \
		 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, \
		 'pending', $18, $19::email_send_source, $20, $21) \
		 RETURNING id",
	)
	.bind(row.id)
	.bind(row.message_id)
	.bind(row.idempotency_key)
	.bind(row.organization_id)
	.bind(row.domain_id)
	.bind(row.user_id)
	.bind(row.apikey_id)
	.bind(row.from_email)
	.bind(row.from_name)
	.bind(&row.to_emails)
	.bind(&row.cc_emails)
	.bind(&row.bcc_emails)
	.bind(row.reply_to)
	.bind(row.subject)
	.bind(row.text_body)
	.bind(row.html_body)
	.bind(&row.attachments)
	.bind(row.provider)
	.bind(row.source)
	.bind(&row.tags)
	.bind(row.size)
	.fetch_optional(db)
	.await
}

/// The template row step 5 reads.
#[derive(Debug, sqlx::FromRow)]
pub struct TemplateRow {
	pub id: String,
	pub subject: Option<String>,
	pub variables: Option<Value>,
}

/// `template.findFirst` by id (when given) or slug, in the organization,
/// not deleted.
pub async fn find_template(
	db: &PgPool,
	organization_id: &str,
	id: Option<&str>,
	slug: &str,
) -> sqlx::Result<Option<TemplateRow>> {
	let (column, value) = match id {
		Some(id) => ("id", id),
		None => ("slug", slug),
	};
	sqlx::query_as(&format!(
		"SELECT id, subject, variables FROM template \
		 WHERE {column} = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1"
	))
	.bind(value)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// The latest major version's rendered HTML: `Some(None)` when that version
/// has none, `None` when there is no major version.
pub async fn latest_major_rendered_html(
	db: &PgPool,
	template_id: &str,
) -> sqlx::Result<Option<Option<String>>> {
	sqlx::query_scalar(
		"SELECT rendered_html FROM template_version \
		 WHERE template_id = $1 AND is_major = true ORDER BY version DESC LIMIT 1",
	)
	.bind(template_id)
	.fetch_optional(db)
	.await
}

/// The organization's contact with this (lowercased) address:
/// `(id, first_name, last_name)`.
pub async fn find_contact(
	db: &PgPool,
	organization_id: &str,
	email: &str,
) -> sqlx::Result<Option<(String, Option<String>, Option<String>)>> {
	sqlx::query_as(
		"SELECT id, first_name, last_name FROM contact \
		 WHERE organization_id = $1 AND lower(email) = $2 LIMIT 1",
	)
	.bind(organization_id)
	.bind(email)
	.fetch_optional(db)
	.await
}

/// `recordRfcMessageId`.
pub async fn set_rfc_message_id(
	db: &PgPool,
	email_log_id: &str,
	rfc_message_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query("UPDATE email_log SET rfc_message_id = $2, updated_at = $3 WHERE id = $1")
		.bind(email_log_id)
		.bind(rfc_message_id)
		.bind(now)
		.execute(db)
		.await?;
	Ok(())
}

/// The sender's Reloop mailbox address, if the sender is one of the sending
/// organization's mailboxes (TS did not filter by organization).
pub async fn find_mailbox_email(
	db: &PgPool,
	email: &str,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(FIND_MAILBOX_EMAIL_SQL)
		.bind(email)
		.bind(organization_id)
		.fetch_optional(db)
		.await
}

const FIND_MAILBOX_EMAIL_SQL: &str =
	"SELECT email FROM mailbox WHERE email = $1 AND organization_id = $2 LIMIT 1";

/// Step 6, unknown outcome: only the error message changes (the row stays
/// `pending` and keeps its idempotency key).
pub async fn mark_outcome_unknown(
	db: &PgPool,
	email_log_id: &str,
	error_message: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query("UPDATE email_log SET error_message = $2, updated_at = $3 WHERE id = $1")
		.bind(email_log_id)
		.bind(error_message)
		.bind(now)
		.execute(db)
		.await?;
	Ok(())
}

/// Step 6, definite rejection: `failed`, and the idempotency key released.
pub async fn mark_failed(
	db: &PgPool,
	email_log_id: &str,
	error_message: &str,
	failed_at: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE email_log SET status = 'failed', error_message = $2, failed_at = $3, \
		 idempotency_key = NULL, updated_at = $3 WHERE id = $1",
	)
	.bind(email_log_id)
	.bind(error_message)
	.bind(failed_at)
	.execute(db)
	.await?;
	Ok(())
}

/// Step 7. Only a `pending` row becomes `sent`: Kumo can deliver before
/// this runs (filing the Sent copy takes a moment), and the logs service
/// may already have moved the row to `delivered` or `bounced`.
pub async fn mark_sent(
	db: &PgPool,
	email_log_id: &str,
	message_id: &str,
	provider_message_id: &str,
	sent_at: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE email_log SET message_id = $2, \
		 status = CASE WHEN status = 'pending' THEN 'sent' ELSE status END, \
		 provider_message_id = $3, sent_at = COALESCE(sent_at, $4), updated_at = $4 WHERE id = $1",
	)
	.bind(email_log_id)
	.bind(message_id)
	.bind(provider_message_id)
	.bind(sent_at)
	.execute(db)
	.await?;
	Ok(())
}

#[cfg(test)]
mod sent_mailbox_tests {
	/// The Sent copy only goes to a mailbox of the sending organization.
	#[test]
	fn sent_mailbox_lookup_is_scoped_to_the_organization() {
		assert!(super::FIND_MAILBOX_EMAIL_SQL.contains("AND organization_id = $2"));
	}
}
