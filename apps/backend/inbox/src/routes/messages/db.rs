//! The messages routes' SQL: the `email_log` reads of
//! `list-sent-messages` and `get-message-attachment`.

use chrono::NaiveDateTime;
use reloop_service::{ApiError, ApiResult, scope::SenderScope};
use serde_json::Value;
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::{mailstore::access::MailboxRow, scope::bare_address};

/// `email_log` columns `getSentMessagesController` returns.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SentRow {
	pub id: String,
	pub message_id: String,
	pub rfc_message_id: Option<String>,
	pub organization_id: String,
	pub domain_id: String,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Option<Value>,
	pub cc_emails: Option<Value>,
	pub bcc_emails: Option<Value>,
	pub subject: String,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub status: String,
	pub error_message: Option<String>,
	pub created_at: NaiveDateTime,
	pub attachments: Option<Value>,
}

/// `escapeLike`: `\`, `%` and `_` get a backslash (Postgres' default LIKE
/// escape character).
pub fn escape_like(value: &str) -> String {
	let mut out = String::with_capacity(value.len());
	for c in value.chars() {
		if matches!(c, '\\' | '%' | '_') {
			out.push('\\');
		}
		out.push(c);
	}
	out
}

/// One sender test of [`sender_scope_condition`] on `lower(from_email)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SenderMatch {
	/// `lower(from_email) = value`
	Equals(String),
	/// `lower(from_email) like value`
	Like(String),
}

/// `senderScopeCondition`: the sender addresses a restricted API key may
/// see, or `None` when the key allows nothing. `from_email` is stored bare
/// or as `Name <address>`. Exact addresses match either way; domains match
/// `…@domain` and `…@domain>…`.
pub fn sender_scope_condition(key_scope: &SenderScope) -> Option<Vec<SenderMatch>> {
	let SenderScope::Restricted { domains, addresses } = key_scope else {
		// Only called for restricted keys, as in TS.
		return None;
	};
	let mut parts = Vec::new();
	for email in addresses {
		parts.push(SenderMatch::Equals(email.clone()));
		parts.push(SenderMatch::Like(format!("%<{}>%", escape_like(email))));
	}
	for domain in domains {
		let domain = escape_like(domain);
		parts.push(SenderMatch::Like(format!("%@{domain}")));
		parts.push(SenderMatch::Like(format!("%@{domain}>%")));
	}
	(!parts.is_empty()).then_some(parts)
}

/// `getSentMessagesController`'s query: the 50 newest `email_log` rows of the
/// organization, optionally limited to the key's senders, one mailbox's
/// address and a search term (subject, text body, sender, recipients).
pub async fn list_sent(
	db: &PgPool,
	organization_id: &str,
	sender_scope: Option<&[SenderMatch]>,
	mailbox: Option<&MailboxRow>,
	q: Option<&str>,
) -> ApiResult<Vec<SentRow>> {
	let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
		"SELECT id, message_id, rfc_message_id, organization_id, domain_id, from_email, \
		 from_name, to_emails, cc_emails, bcc_emails, subject, text_body, html_body, \
		 status::text AS status, error_message, created_at, attachments \
		 FROM email_log WHERE organization_id = ",
	);
	qb.push_bind(organization_id.to_string());

	if let Some(parts) = sender_scope {
		qb.push(" AND (");
		for (i, part) in parts.iter().enumerate() {
			if i > 0 {
				qb.push(" OR ");
			}
			match part {
				SenderMatch::Equals(value) => {
					qb.push("lower(from_email) = ").push_bind(value.clone());
				}
				SenderMatch::Like(pattern) => {
					qb.push("lower(from_email) like ")
						.push_bind(pattern.clone());
				}
			}
		}
		qb.push(")");
	}

	if let Some(mbx) = mailbox {
		let email = bare_address(&mbx.email);
		// Match bare address or "Name <address>" stored in fromEmail. The
		// address is not LIKE-escaped, as in TS.
		qb.push(" AND (from_email = ")
			.push_bind(mbx.email.clone())
			.push(" OR from_email = ")
			.push_bind(email.clone())
			.push(" OR lower(from_email) = ")
			.push_bind(email.clone())
			.push(" OR lower(from_email) like ")
			.push_bind(format!("%<{email}>%"))
			.push(")");
	}

	if let Some(term) = q
		.map(reloop_service::scope::js_trim)
		.filter(|t| !t.is_empty())
	{
		// Not LIKE-escaped, as in TS (the organization's own log).
		let like = format!("%{term}%");
		qb.push(" AND (cast(subject as text) ilike ")
			.push_bind(like.clone())
			.push(" OR cast(text_body as text) ilike ")
			.push_bind(like.clone())
			.push(" OR cast(from_email as text) ilike ")
			.push_bind(like.clone())
			.push(" OR cast(to_emails as text) ilike ")
			.push_bind(like)
			.push(")");
	}

	qb.push(" ORDER BY created_at DESC LIMIT 50");
	qb.build_query_as::<SentRow>()
		.fetch_all(db)
		.await
		.map_err(ApiError::internal)
}

/// An `email_log` row's `attachments` and `created_at`, within the
/// organization.
pub async fn email_log_attachments(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> ApiResult<Option<(Option<Value>, NaiveDateTime)>> {
	sqlx::query_as(
		"SELECT attachments, created_at FROM email_log WHERE id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)
}

#[cfg(test)]
mod tests {
	//! The `senderScopeCondition` cases of `test/api-key-mailbox-scope.test.ts`.
	use reloop_service::scope::ScopeEntry;

	use super::*;

	fn scope(entries: &[(&str, Option<&str>, bool)]) -> SenderScope {
		SenderScope::from_entries(entries.iter().map(|(domain, email, deleted)| ScopeEntry {
			domain: domain.to_string(),
			email: email.map(str::to_string),
			domain_deleted: *deleted,
		}))
	}

	#[test]
	fn returns_sql_when_the_key_allows_at_least_one_sender() {
		let domain_scope = scope(&[("agents.acme.com", None, false)]);
		let address_scope = scope(&[("acme.com", Some("billing@acme.com"), false)]);
		assert_eq!(
			sender_scope_condition(&domain_scope),
			Some(vec![
				SenderMatch::Like("%@agents.acme.com".into()),
				SenderMatch::Like("%@agents.acme.com>%".into()),
			])
		);
		assert_eq!(
			sender_scope_condition(&address_scope),
			Some(vec![
				SenderMatch::Equals("billing@acme.com".into()),
				SenderMatch::Like("%<billing@acme.com>%".into()),
			])
		);
	}

	#[test]
	fn returns_null_when_every_scoped_domain_is_deleted() {
		assert_eq!(
			sender_scope_condition(&scope(&[("acme.com", None, true)])),
			None
		);
	}

	#[test]
	fn escapes_like_wildcards() {
		assert_eq!(escape_like(r"a_b%c\d"), r"a\_b\%c\\d");
		assert_eq!(
			sender_scope_condition(&scope(&[("my_co.com", None, false)])),
			Some(vec![
				SenderMatch::Like(r"%@my\_co.com".into()),
				SenderMatch::Like(r"%@my\_co.com>%".into()),
			])
		);
	}
}
