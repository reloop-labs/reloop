//! The compose routes' SQL: pending sends and the legacy (pre-Dovecot)
//! `inbound_email` / `email_log` rows that replies and forwards fall back to.

use chrono::NaiveDateTime;
use reloop_service::{ApiError, ApiResult};
use serde_json::Value;
use sqlx::{PgPool, types::Json};

use crate::inbound_attachment_content::StoredInboundAttachment;

/// A legacy received message (`inbound_email`).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct InboundRow {
	pub id: String,
	pub mailbox_id: String,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	pub cc_emails: Option<Value>,
	pub reply_to: Option<String>,
	pub subject: Option<String>,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub raw_message: Option<String>,
	pub message_id: Option<String>,
	pub references: Option<Value>,
	pub date: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
}

/// `db.query.inboundEmail.findFirst({ id, organizationId })`.
pub async fn find_inbound(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> ApiResult<Option<InboundRow>> {
	sqlx::query_as(
		"SELECT id, mailbox_id, from_email, from_name, to_emails, cc_emails, reply_to, subject, \
		 text_body, html_body, raw_message, message_id, \"references\", date, created_at \
		 FROM inbound_email WHERE id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)
}

/// A sent message (`email_log`).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EmailLogRow {
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Value,
	pub cc_emails: Option<Value>,
	pub reply_to: Option<String>,
	pub subject: String,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub attachments: Option<Value>,
	pub message_id: String,
	pub sent_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
}

/// `db.query.emailLog.findFirst({ id, organizationId })`.
pub async fn find_email_log(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> ApiResult<Option<EmailLogRow>> {
	sqlx::query_as(
		"SELECT from_email, from_name, to_emails, cc_emails, reply_to, subject, text_body, \
		 html_body, attachments, message_id, sent_at, created_at \
		 FROM email_log WHERE id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)
}

/// `db.query.mailbox.findFirst({ where: eq(mailbox.id, id) })`'s `email`
/// (reply-all looks the sending mailbox up by id only, as in TS).
pub async fn mailbox_email(db: &PgPool, mailbox_id: &str) -> ApiResult<Option<String>> {
	sqlx::query_scalar("SELECT email FROM mailbox WHERE id = $1 LIMIT 1")
		.bind(mailbox_id)
		.fetch_optional(db)
		.await
		.map_err(ApiError::internal)
}

/// `insert(pendingOutboundEmail).values({...}).returning()`: the new row's
/// id (`pout_` + cuid2, drizzle's `$defaultFn`).
pub async fn insert_pending(
	db: &PgPool,
	organization_id: &str,
	mailbox_id: &str,
	send_at: NaiveDateTime,
	payload: &Value,
) -> ApiResult<Option<String>> {
	sqlx::query_scalar(
		"INSERT INTO pending_outbound_email (id, organization_id, mailbox_id, status, send_at, payload) \
		 VALUES ($1, $2, $3, 'pending', $4, $5) RETURNING id",
	)
	.bind(format!("pout_{}", cuid2::create_id()))
	.bind(organization_id)
	.bind(mailbox_id)
	.bind(send_at)
	.bind(Json(payload))
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)
}

/// The pending send's status, when the organization has it.
pub async fn pending_status(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> ApiResult<Option<String>> {
	sqlx::query_scalar(
		"SELECT status::text FROM pending_outbound_email \
		 WHERE id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)
}

/// `update(pendingOutboundEmail).set({ status: "cancelled" }).where(id)`
/// (drizzle's `$onUpdate` also set `updated_at`). The id of the updated row.
pub async fn cancel_pending(
	db: &PgPool,
	id: &str,
	now: NaiveDateTime,
) -> ApiResult<Option<String>> {
	sqlx::query_scalar(
		"UPDATE pending_outbound_email SET status = 'cancelled', updated_at = $2 \
		 WHERE id = $1 RETURNING id",
	)
	.bind(id)
	.bind(now)
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)
}

/// The `inbound_attachment` rows of a legacy message the forward selected.
pub async fn selected_inbound_attachments(
	db: &PgPool,
	inbound_email_id: &str,
	ids: &[String],
) -> ApiResult<Vec<StoredInboundAttachment>> {
	sqlx::query_as(
		"SELECT filename, content_type, size, content_id, checksum FROM inbound_attachment \
		 WHERE inbound_email_id = $1 AND id = ANY($2)",
	)
	.bind(inbound_email_id)
	.bind(ids)
	.fetch_all(db)
	.await
	.map_err(ApiError::internal)
}

#[cfg(test)]
mod tests {
	//! Opt-in database tests (`INBOX_DB_TESTS=1`, local stack).
	use super::*;

	async fn pool() -> Option<PgPool> {
		if std::env::var("INBOX_DB_TESTS").as_deref() != Ok("1") {
			return None;
		}
		let url = std::env::var("PG_URL")
			.unwrap_or_else(|_| "postgresql://reloop:reloop123@localhost:5432/reloop".into());
		Some(PgPool::connect(&url).await.expect("connect"))
	}

	#[tokio::test]
	async fn pending_send_queue_and_cancel_round_trip() {
		let Some(db) = pool().await else { return };
		let org: Option<(String, String)> =
			sqlx::query_as("SELECT organization_id, id FROM mailbox LIMIT 1")
				.fetch_optional(&db)
				.await
				.unwrap();
		let Some((org, mailbox)) = org else { return };
		let send_at = crate::models::now_millis() + chrono::Duration::days(365);
		let payload = serde_json::json!({ "to": "a@example.com", "subject": "test" });
		let id = insert_pending(&db, &org, &mailbox, send_at, &payload)
			.await
			.unwrap()
			.unwrap();
		let cleanup = || async {
			sqlx::query("DELETE FROM pending_outbound_email WHERE id = $1")
				.bind(&id)
				.execute(&db)
				.await
				.unwrap();
		};
		assert!(id.starts_with("pout_"));
		assert_eq!(
			pending_status(&db, &id, &org).await.unwrap().as_deref(),
			Some("pending")
		);
		assert_eq!(pending_status(&db, &id, "org_other").await.unwrap(), None);
		let updated = cancel_pending(&db, &id, crate::models::now_millis())
			.await
			.unwrap();
		let status = pending_status(&db, &id, &org).await.unwrap();
		cleanup().await;
		assert_eq!(updated.as_deref(), Some(id.as_str()));
		assert_eq!(status.as_deref(), Some("cancelled"));
	}
}
