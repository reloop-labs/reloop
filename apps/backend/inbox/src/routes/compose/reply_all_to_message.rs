//! `POST /v1/messages/{id}/reply-all` (routes/messages/reply-all-to-message).

use axum::{
	Json,
	extract::{Path, State},
	http::HeaderMap,
};
use reloop_service::{ApiResult, auth::Auth};
use serde_json::Value;

use super::{
	db, errors,
	models::{Recipients, ReplyAllBody, SendEmailResponse, attachments_value},
	shared::{default_reply_all_cc, header, non_empty, recipients_list, string_array},
};
use crate::{
	extract::JsonBody,
	mail_send::{
		SendFromInbox, mailbox_for_sender, proxy_send_to_mail_service, reply_subject,
		reply_threading_headers,
	},
	mailstore::service::original_message,
	scope,
	state::AppState,
};

/// `body.cc !== undefined ? body.cc : defaultCc`, as a list (an empty
/// string is no CC).
fn cc_list(body_cc: Option<&Recipients>, default_cc: Vec<String>) -> Vec<String> {
	match body_cc {
		Some(Recipients::Many(list)) => list.clone(),
		Some(Recipients::One(one)) if one.is_empty() => Vec::new(),
		Some(Recipients::One(one)) => vec![one.clone()],
		None => default_cc,
	}
}

/// `ccList.length > 0 ? ccList : undefined`.
fn cc_value(list: Vec<String>) -> Option<Value> {
	(!list.is_empty()).then(|| Value::from(list))
}

/// Reply All to Message
///
/// Reply all to an email message, copying all original recipients
#[utoipa::path(
	post,
	path = "/v1/messages/{id}/reply-all",
	tag = "Messages",
	operation_id = "postApiInboxV1MessagesByIdReply-all",
	params(
		("id" = String, Path, description = "Message ID to reply all to"),
	),
	request_body = ReplyAllBody,
	responses(
		(status = 200, description = "Response for status 200", body = SendEmailResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn reply_all_to_message(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
	headers: HeaderMap,
	JsonBody(body): JsonBody<ReplyAllBody>,
) -> ApiResult<Json<SendEmailResponse>> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope =
		scope::resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	scope::assert_message_allowed(&state.db, &scope, organization_id, &id).await?;
	if let Some(thread_id) = body.thread_id.as_deref().filter(|t| !t.is_empty()) {
		scope::assert_thread_allowed(&state.db, &scope, organization_id, thread_id).await?;
	}

	let api_key = header(&headers, "x-api-key").unwrap_or_default();
	let cookie = header(&headers, "cookie");

	// Mail in Dovecot (the route already checked the API key scope).
	if let Some(original) =
		original_message(&state, organization_id, &scope::UNRESTRICTED, &id).await?
	{
		let reply_to = match &body.to {
			Some(to) => to.to_value(),
			None if original.outbound => Value::String(
				original
					.to
					.first()
					.cloned()
					.unwrap_or_else(|| original.from_email.clone()),
			),
			None => Value::String(
				original
					.reply_to
					.clone()
					.unwrap_or_else(|| original.from_email.clone()),
			),
		};
		// Drop ourselves (any case / +tag), the reply's own recipients, and dupes.
		let default_cc = default_reply_all_cc(
			&original.mailbox_email,
			&recipients_list(&reply_to),
			&original.to,
			&original.cc,
		);
		let cc = cc_list(body.cc.as_ref(), default_cc);
		tracing::info!(
			"[INBOX] Reply-all to message {id} (thread: {})",
			original.thread_id
		);
		let result = proxy_send_to_mail_service(
			&state,
			&SendFromInbox {
				mailbox_id: original.mailbox_id.clone(),
				organization_id: organization_id.to_string(),
				user_id: Some(ctx.user_id.clone()),
				api_key_id: ctx.api_key_id.clone(),
				to: Some(reply_to),
				subject: Some(Value::String(reply_subject(
					original.subject.as_deref().unwrap_or_default(),
				))),
				text: body.text.clone().map(Value::String),
				html: body.html.clone().map(Value::String),
				cc: cc_value(cc),
				bcc: body.bcc.as_ref().map(|r| r.to_value()),
				attachments: body.attachments.as_deref().map(attachments_value),
				thread_id: Some(Value::String(
					non_empty(body.thread_id.clone()).unwrap_or_else(|| original.thread_id.clone()),
				)),
				headers: reply_threading_headers(
					original.message_id.as_deref(),
					Some(&Value::from(original.references.clone())),
				),
			},
			api_key,
			cookie,
		)
		.await?;
		return Ok(Json(SendEmailResponse::from_mail_service(result)?));
	}

	// Fetch original message (inbound or outbound log)
	struct Legacy {
		mailbox_id: String,
		default_reply_to: String,
		subject: String,
		header_msg_id: Option<String>,
		header_refs: Option<Value>,
		to_emails: Vec<String>,
		cc_emails: Vec<String>,
	}
	let legacy = match db::find_inbound(&state.db, &id, organization_id).await? {
		Some(inbound) => Legacy {
			mailbox_id: inbound.mailbox_id,
			default_reply_to: inbound.reply_to.unwrap_or(inbound.from_email),
			subject: inbound.subject.unwrap_or_default(),
			header_msg_id: inbound.message_id,
			header_refs: inbound.references,
			to_emails: inbound.to_emails,
			cc_emails: string_array(inbound.cc_emails.as_ref()),
		},
		None => {
			let Some(outbound) = db::find_email_log(&state.db, &id, organization_id).await? else {
				return Err(errors::message_not_found(&id));
			};
			let mailbox_id =
				mailbox_for_sender(&state.db, organization_id, &outbound.from_email).await?;
			let to_array = string_array(Some(&outbound.to_emails));
			let default_reply_to = non_empty(to_array.first().cloned())
				.or_else(|| non_empty(outbound.reply_to.clone()))
				.unwrap_or_else(|| outbound.from_email.clone());
			Legacy {
				mailbox_id,
				default_reply_to,
				subject: outbound.subject,
				header_msg_id: non_empty(Some(outbound.message_id)),
				header_refs: None,
				to_emails: to_array,
				cc_emails: string_array(outbound.cc_emails.as_ref()),
			}
		}
	};

	let resolved_thread_id = body.thread_id.clone();

	// Resolve mailbox to get our email
	let our_email = db::mailbox_email(&state.db, &legacy.mailbox_id)
		.await?
		.unwrap_or_default();

	// Build reply-all recipients
	let reply_to = match &body.to {
		Some(to) => to.to_value(),
		None => Value::String(legacy.default_reply_to),
	};

	// Drop ourselves (any case / +tag), the reply's own recipients, and dupes.
	let default_cc = default_reply_all_cc(
		&our_email,
		&recipients_list(&reply_to),
		&legacy.to_emails,
		&legacy.cc_emails,
	);
	let cc = cc_list(body.cc.as_ref(), default_cc);

	let subject = reply_subject(&legacy.subject);

	tracing::info!("[INBOX] Reply-all to message {id}");

	let result = proxy_send_to_mail_service(
		&state,
		&SendFromInbox {
			mailbox_id: legacy.mailbox_id,
			organization_id: organization_id.to_string(),
			user_id: Some(ctx.user_id.clone()),
			api_key_id: ctx.api_key_id.clone(),
			to: Some(reply_to),
			subject: Some(Value::String(subject)),
			text: body.text.clone().map(Value::String),
			html: body.html.clone().map(Value::String),
			cc: cc_value(cc),
			bcc: body.bcc.as_ref().map(|r| r.to_value()),
			attachments: body.attachments.as_deref().map(attachments_value),
			thread_id: resolved_thread_id.map(Value::String),
			headers: reply_threading_headers(
				legacy.header_msg_id.as_deref(),
				legacy.header_refs.as_ref(),
			),
		},
		api_key,
		cookie,
	)
	.await?;
	Ok(Json(SendEmailResponse::from_mail_service(result)?))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn cc_override_wins_and_empty_means_none() {
		let default = vec!["a@x.com".to_string()];
		assert_eq!(cc_list(None, default.clone()), default);
		assert!(cc_list(Some(&Recipients::One(String::new())), default.clone()).is_empty());
		assert_eq!(
			cc_list(Some(&Recipients::One("b@x.com".into())), default.clone()),
			["b@x.com"]
		);
		assert!(cc_list(Some(&Recipients::Many(vec![])), default).is_empty());
		assert_eq!(cc_value(Vec::new()), None);
	}
}
