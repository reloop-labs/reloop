//! Every SQL query the inbound routes run.

use std::collections::HashMap;

use sqlx::PgExecutor;

use super::models::{AttachmentRow, InboundAttachment, InboundDetailRow, InboundItemRow};

/// `$1` organization (NULL for any), `$2` status (NULL for any), `$3` the
/// escaped `ILIKE` pattern (NULL for no search) over sender, subject,
/// recipients and mailbox address.
const FILTER: &str = r#"($1::text IS NULL OR e.organization_id = $1)
	AND ($2::text IS NULL OR e.status::text = $2)
	AND ($3::text IS NULL
		OR e.from_email ILIKE $3 ESCAPE '\'
		OR e.subject ILIKE $3 ESCAPE '\'
		OR cast(e.to_emails AS text) ILIKE $3 ESCAPE '\'
		OR mb.email ILIKE $3 ESCAPE '\')"#;

pub struct Filters<'a> {
	pub organization_id: Option<&'a str>,
	pub status: Option<&'a str>,
	pub pattern: Option<&'a str>,
}

pub async fn count<'e>(executor: impl PgExecutor<'e>, filters: &Filters<'_>) -> sqlx::Result<i64> {
	sqlx::query_scalar(&format!(
		r#"SELECT count(*) FROM inbound_email e
		LEFT JOIN mailbox mb ON mb.id = e.mailbox_id
		WHERE {FILTER}"#
	))
	.bind(filters.organization_id)
	.bind(filters.status)
	.bind(filters.pattern)
	.fetch_one(executor)
	.await
}

pub async fn list<'e>(
	executor: impl PgExecutor<'e>,
	filters: &Filters<'_>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<InboundItemRow>> {
	sqlx::query_as(&format!(
		r#"SELECT e.id, e.organization_id, o.name AS organization_name, e.mailbox_id,
			mb.email AS mailbox_email, e.from_email, e.from_name, e.to_emails, e.subject,
			e.status::text AS status, e.is_spam, e.spam_score, e.size, e.created_at
		FROM inbound_email e
		LEFT JOIN mailbox mb ON mb.id = e.mailbox_id
		LEFT JOIN organization o ON o.id = e.organization_id
		WHERE {FILTER}
		ORDER BY e.created_at DESC, e.id
		LIMIT $4 OFFSET $5"#
	))
	.bind(filters.organization_id)
	.bind(filters.status)
	.bind(filters.pattern)
	.bind(limit)
	.bind(offset)
	.fetch_all(executor)
	.await
}

/// Attachment metadata of `email_ids`, grouped by email.
pub async fn attachments_by_email<'e>(
	executor: impl PgExecutor<'e>,
	email_ids: &[String],
) -> sqlx::Result<HashMap<String, Vec<InboundAttachment>>> {
	if email_ids.is_empty() {
		return Ok(HashMap::new());
	}
	let rows: Vec<AttachmentRow> = sqlx::query_as(
		r#"SELECT inbound_email_id, id, filename, content_type, size, content_disposition, content_id
		FROM inbound_attachment
		WHERE inbound_email_id = ANY($1)
		ORDER BY created_at, id"#,
	)
	.bind(email_ids)
	.fetch_all(executor)
	.await?;
	let mut grouped: HashMap<String, Vec<InboundAttachment>> = HashMap::new();
	for row in rows {
		grouped
			.entry(row.inbound_email_id.clone())
			.or_default()
			.push(row.into());
	}
	Ok(grouped)
}

pub async fn find_detail<'e>(
	executor: impl PgExecutor<'e>,
	email_id: &str,
) -> sqlx::Result<Option<InboundDetailRow>> {
	sqlx::query_as(
		r#"SELECT e.id, e.mailbox_id, mb.email AS mailbox_email,
			mb.display_name AS mailbox_display_name, e.organization_id,
			o.name AS organization_name, e.from_email, e.from_name, e.to_emails,
			e.cc_emails, e.bcc_emails, e.reply_to, e.subject, e.text_body, e.html_body,
			e.snippet, e.raw_message, e.size, e.status::text AS status, e.is_read,
			e.is_starred, e.is_spam, e.spam_score, e.message_id, e.thread_id,
			e.in_reply_to, e.headers, e.date, e.created_at
		FROM inbound_email e
		LEFT JOIN mailbox mb ON mb.id = e.mailbox_id
		LEFT JOIN organization o ON o.id = e.organization_id
		WHERE e.id = $1"#,
	)
	.bind(email_id)
	.fetch_optional(executor)
	.await
}
