//! `GET /v1/messages/sent` (routes/messages/list-sent-messages).

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth, scope::SenderScope};
use serde_json::Value;

use super::{
	db::{self, SentRow},
	models::{ListSentMessagesQuery, SentMessage},
	organization_id,
};
use crate::{
	extract::QueryParams,
	mailstore::{
		access::find_mailbox,
		service::{self, SentRef},
	},
	models::iso_naive,
	outbound_attachments::map_email_log_attachments,
	scope::{self, MailboxScope, assert_mailbox_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// List Sent Messages
///
/// Retrieve sent emails (outbound logs) for the active organization
#[utoipa::path(
	get,
	path = "/v1/messages/sent",
	tag = "Messages",
	operation_id = "getApiInboxV1MessagesSent",
	params(
		("mailboxId" = Option<String>, Query, description = "Filter sent messages by mailbox ID"),
		("q" = Option<String>, Query, description = "Search subject, body, and recipients"),
	),
	responses(
		(status = 200, description = "Response for status 200", body = Vec<SentMessage>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_sent_messages(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	QueryParams(query): QueryParams<ListSentMessagesQuery>,
) -> ApiResult<Json<Vec<SentMessage>>> {
	let organization_id = organization_id(&ctx);
	let scope =
		resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	let mailbox_id = query.mailbox_id.as_deref().filter(|id| !id.is_empty());
	if mailbox_id.is_some() {
		assert_mailbox_allowed(&scope, mailbox_id)?;
	}
	let sender_scope = match &scope {
		MailboxScope::Restricted { key_scope, .. } => Some(key_scope),
		MailboxScope::Unrestricted => None,
	};
	get_sent_messages(
		&state,
		organization_id,
		mailbox_id,
		query.q.as_deref(),
		sender_scope,
	)
	.await
	.map(Json)
}

/// `getSentMessagesController`.
async fn get_sent_messages(
	state: &AppState,
	organization_id: &str,
	mailbox_id: Option<&str>,
	q: Option<&str>,
	// Set for restricted API keys: only senders the key allows.
	sender_scope: Option<&SenderScope>,
) -> ApiResult<Vec<SentMessage>> {
	let allowed = match sender_scope {
		Some(key_scope) => match db::sender_scope_condition(key_scope) {
			Some(parts) => Some(parts),
			None => return Ok(Vec::new()),
		},
		None => None,
	};

	let mailbox = match mailbox_id {
		Some(id) => match find_mailbox(&state.db, organization_id, id, &scope::UNRESTRICTED).await?
		{
			Some(mbx) => Some(mbx),
			None => return Ok(Vec::new()),
		},
		None => None,
	};

	let sent_emails = db::list_sent(
		&state.db,
		organization_id,
		allowed.as_deref(),
		mailbox.as_ref(),
		q,
	)
	.await?;
	if sent_emails.is_empty() {
		return Ok(Vec::new());
	}

	// Their Sent copy in Dovecot places each send in its conversation.
	let refs: Vec<SentRef> = sent_emails
		.iter()
		.map(|e| SentRef {
			id: e.id.clone(),
			from_email: e.from_email.clone(),
			rfc_message_id: e.rfc_message_id.clone(),
		})
		.collect();
	let links = service::sent_thread_links(state, organization_id, &refs).await?;

	Ok(sent_emails
		.into_iter()
		.map(|email| {
			let linked = links.get(&email.id);
			sent_message(email, linked)
		})
		.collect())
}

/// One row as the controller mapped it.
fn sent_message(email: SentRow, linked: Option<&service::SentThreadLink>) -> SentMessage {
	SentMessage {
		to_emails: to_emails(email.to_emails.as_ref()),
		cc_emails: array_or_empty(email.cc_emails.as_ref()),
		bcc_emails: array_or_empty(email.bcc_emails.as_ref()),
		attachments: map_email_log_attachments(email.attachments.as_ref()),
		created_at: iso_naive(&email.created_at),
		thread_id: linked.map(|l| l.thread_id.clone()),
		is_starred: linked.is_some_and(|l| l.is_starred),
		id: email.id,
		message_id: email.message_id,
		organization_id: email.organization_id,
		domain_id: email.domain_id,
		from_email: email.from_email,
		from_name: email.from_name,
		// `email.subject || ""`; the column is NOT NULL.
		subject: email.subject,
		text_body: email.text_body,
		html_body: email.html_body,
		status: email.status,
		error_message: email.error_message,
	}
}

/// `Array.isArray(v) ? v : []`.
fn array_or_empty(value: Option<&Value>) -> Vec<Value> {
	match value {
		Some(Value::Array(items)) => items.clone(),
		_ => Vec::new(),
	}
}

/// `Array.isArray(v) ? v : v ? [String(v)] : []`.
fn to_emails(value: Option<&Value>) -> Vec<Value> {
	match value {
		Some(Value::Array(items)) => items.clone(),
		None | Some(Value::Null) | Some(Value::Bool(false)) => Vec::new(),
		Some(Value::String(s)) if s.is_empty() => Vec::new(),
		Some(Value::Number(n)) if n.as_f64() == Some(0.0) => Vec::new(),
		Some(Value::String(s)) => vec![Value::String(s.clone())],
		Some(Value::Number(n)) => vec![Value::String(n.to_string())],
		Some(Value::Bool(true)) => vec![Value::String("true".into())],
		Some(Value::Object(_)) => vec![Value::String("[object Object]".into())],
	}
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;
	use serde_json::json;

	use super::*;

	fn row() -> SentRow {
		SentRow {
			id: "eml_1".into(),
			message_id: "<m1@x>".into(),
			rfc_message_id: Some("<m1@x>".into()),
			organization_id: "org_1".into(),
			domain_id: "dom_1".into(),
			from_email: "Acme <a@acme.com>".into(),
			from_name: None,
			to_emails: Some(json!("b@x.com")),
			cc_emails: None,
			bcc_emails: Some(json!(["c@x.com"])),
			subject: "Hi".into(),
			text_body: Some("t".into()),
			html_body: None,
			status: "delivered".into(),
			error_message: None,
			created_at: NaiveDate::from_ymd_opt(2026, 1, 2)
				.unwrap()
				.and_hms_milli_opt(3, 4, 5, 6)
				.unwrap(),
			attachments: Some(json!([])),
		}
	}

	#[test]
	fn maps_rows_in_schema_order() {
		let link = service::SentThreadLink {
			thread_id: "thr_1".into(),
			is_starred: true,
		};
		let out = serde_json::to_string(&sent_message(row(), Some(&link))).unwrap();
		assert_eq!(
			out,
			r#"{"id":"eml_1","messageId":"<m1@x>","organizationId":"org_1","domainId":"dom_1","fromEmail":"Acme <a@acme.com>","fromName":null,"toEmails":["b@x.com"],"ccEmails":[],"bccEmails":["c@x.com"],"subject":"Hi","textBody":"t","htmlBody":null,"status":"delivered","errorMessage":null,"createdAt":"2026-01-02T03:04:05.006Z","threadId":"thr_1","isStarred":true,"attachments":[]}"#
		);
		let unlinked = sent_message(row(), None);
		assert_eq!((unlinked.thread_id, unlinked.is_starred), (None, false));
	}

	#[test]
	fn to_emails_follows_js_truthiness() {
		assert!(to_emails(None).is_empty());
		assert!(to_emails(Some(&json!(""))).is_empty());
		assert!(to_emails(Some(&json!(0))).is_empty());
		assert_eq!(to_emails(Some(&json!(5))), vec![json!("5")]);
		assert_eq!(to_emails(Some(&json!({}))), vec![json!("[object Object]")]);
	}
}
