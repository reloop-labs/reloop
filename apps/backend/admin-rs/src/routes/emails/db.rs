//! Every SQL query the emails routes run.

use chrono::NaiveDateTime;
use serde_json::Value;
use sqlx::{PgPool, Postgres, QueryBuilder};

use super::models::{EmailEventRow, EmailListFilter};

/// `email_status` values; anything else matches no row.
pub const EMAIL_STATUSES: [&str; 7] = [
	"pending",
	"sent",
	"delivered",
	"failed",
	"bounced",
	"spam",
	"archived",
];

/// A row of `GET /v1/emails`.
#[derive(Debug, sqlx::FromRow)]
pub struct EmailListRow {
	pub id: String,
	pub organization_id: String,
	pub from_email: String,
	pub to_emails: Value,
	pub subject: String,
	pub status: String,
	pub attachments: Option<Value>,
	pub created_at: NaiveDateTime,
	pub sent_at: Option<NaiveDateTime>,
}

/// `WHERE ..` for the list and its count. `status` must be a known
/// `email_status` (checked by the caller) so the index on it is usable.
fn push_filters(builder: &mut QueryBuilder<'_, Postgres>, filter: &EmailListFilter) {
	builder.push(" WHERE TRUE");
	if let Some(organization_id) = &filter.organization_id {
		builder
			.push(" AND organization_id = ")
			.push_bind(organization_id.clone());
	}
	if let Some(user_id) = &filter.user_id {
		builder.push(" AND user_id = ").push_bind(user_id.clone());
	}
	if let Some(status) = &filter.status {
		builder
			.push(" AND status = ")
			.push_bind(status.clone())
			.push("::email_status");
	}
	if let Some(pattern) = &filter.pattern {
		builder
			.push(" AND (from_email ILIKE ")
			.push_bind(pattern.clone())
			.push(r" ESCAPE '\' OR subject ILIKE ")
			.push_bind(pattern.clone())
			.push(r" ESCAPE '\' OR to_emails::text ILIKE ")
			.push_bind(pattern.clone())
			.push(r" ESCAPE '\')");
	}
}

pub async fn count_emails(db: &PgPool, filter: &EmailListFilter) -> sqlx::Result<i64> {
	let mut builder = QueryBuilder::new("SELECT count(*) FROM email_log");
	push_filters(&mut builder, filter);
	builder.build_query_scalar().fetch_one(db).await
}

/// Newest first; `id` breaks ties so a page never repeats or skips a row
/// (a batch send writes many rows in the same millisecond).
fn list_query(filter: &EmailListFilter, limit: i64, offset: i64) -> QueryBuilder<'_, Postgres> {
	let mut builder = QueryBuilder::new(
		"SELECT id, organization_id, from_email, to_emails, subject, status::text AS status, \
		 attachments, created_at, sent_at FROM email_log",
	);
	push_filters(&mut builder, filter);
	builder
		.push(" ORDER BY created_at DESC, id DESC LIMIT ")
		.push_bind(limit)
		.push(" OFFSET ")
		.push_bind(offset);
	builder
}

pub async fn list_emails(
	db: &PgPool,
	filter: &EmailListFilter,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<EmailListRow>> {
	list_query(filter, limit, offset)
		.build_query_as()
		.fetch_all(db)
		.await
}

/// An `email_log` row with its organization and domain names.
#[derive(Debug, sqlx::FromRow)]
pub struct EmailDetailRow {
	pub id: String,
	pub message_id: String,
	pub organization_id: String,
	pub organization_name: Option<String>,
	pub domain_id: String,
	pub domain_name: Option<String>,
	pub user_id: Option<String>,
	pub apikey_id: Option<String>,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Value,
	pub cc_emails: Option<Value>,
	pub bcc_emails: Option<Value>,
	pub reply_to: Option<String>,
	pub subject: String,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub raw_message: Option<String>,
	pub status: String,
	pub priority: String,
	pub error_message: Option<String>,
	pub provider: String,
	pub provider_message_id: Option<String>,
	pub size: i64,
	pub headers: Option<Value>,
	pub sent_at: Option<NaiveDateTime>,
	pub delivered_at: Option<NaiveDateTime>,
	pub failed_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
	pub attachments: Option<Value>,
}

pub async fn find_email(db: &PgPool, email_id: &str) -> sqlx::Result<Option<EmailDetailRow>> {
	sqlx::query_as(
		r#"SELECT e.id, e.message_id, e.organization_id, o.name AS organization_name,
			e.domain_id, d.domain AS domain_name, e.user_id, e.apikey_id,
			e.from_email, e.from_name, e.to_emails, e.cc_emails, e.bcc_emails, e.reply_to,
			e.subject, e.text_body, e.html_body, e.raw_message,
			e.status::text AS status, e.priority::text AS priority, e.error_message,
			e.provider, e.provider_message_id, e.size, e.headers,
			e.sent_at, e.delivered_at, e.failed_at, e.created_at, e.updated_at, e.attachments
		FROM email_log e
		LEFT JOIN organization o ON o.id = e.organization_id
		LEFT JOIN domain d ON d.id = e.domain_id
		WHERE e.id = $1"#,
	)
	.bind(email_id)
	.fetch_optional(db)
	.await
}

pub async fn list_events(db: &PgPool, email_id: &str) -> sqlx::Result<Vec<EmailEventRow>> {
	sqlx::query_as(
		r#"SELECT id, type::text AS type, metadata, created_at
		FROM email_event WHERE email_log_id = $1 ORDER BY created_at ASC"#,
	)
	.bind(email_id)
	.fetch_all(db)
	.await
}

/// What the attachment download reads.
#[derive(Debug, sqlx::FromRow)]
pub struct EmailRawRow {
	pub id: String,
	pub organization_id: String,
	pub raw_message: Option<String>,
	pub attachments: Option<Value>,
}

pub async fn find_email_raw(db: &PgPool, email_id: &str) -> sqlx::Result<Option<EmailRawRow>> {
	sqlx::query_as(
		"SELECT id, organization_id, raw_message, attachments FROM email_log WHERE id = $1",
	)
	.bind(email_id)
	.fetch_optional(db)
	.await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn list_breaks_created_at_ties_by_id() {
		let sql = list_query(&EmailListFilter::default(), 50, 0).into_sql();
		assert!(
			sql.contains("ORDER BY created_at DESC, id DESC LIMIT"),
			"{sql}"
		);
	}
}
