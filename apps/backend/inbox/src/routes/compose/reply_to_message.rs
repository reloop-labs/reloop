//! `POST /v1/messages/{id}/reply` (routes/messages/reply-to-message).

use axum::{
	Json,
	extract::{Path, State},
	http::HeaderMap,
};
use reloop_service::{ApiResult, auth::Auth};
use serde_json::Value;

use super::{
	db, errors,
	models::{ReplyBody, SendEmailResponse, attachments_value},
	shared::{header, non_empty},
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

/// Reply to Message
///
/// Reply to an email message, preserving thread context and header references
#[utoipa::path(
	post,
	path = "/v1/messages/{id}/reply",
	tag = "Messages",
	operation_id = "postApiInboxV1MessagesByIdReply",
	params(
		("id" = String, Path, description = "Message ID to reply to"),
	),
	request_body = ReplyBody,
	responses(
		(status = 200, description = "Response for status 200", body = SendEmailResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn reply_to_message(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
	headers: HeaderMap,
	JsonBody(body): JsonBody<ReplyBody>,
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
		tracing::info!(
			"[INBOX] Replying to message {id} (thread: {})",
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
				cc: body.cc.as_ref().map(|r| r.to_value()),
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
	let (mailbox_id, default_reply_to, original_subject, header_msg_id, header_refs) =
		match db::find_inbound(&state.db, &id, organization_id).await? {
			Some(inbound) => (
				inbound.mailbox_id,
				inbound.reply_to.unwrap_or(inbound.from_email),
				inbound.subject.unwrap_or_default(),
				inbound.message_id,
				inbound.references,
			),
			None => {
				let Some(outbound) = db::find_email_log(&state.db, &id, organization_id).await?
				else {
					return Err(errors::message_not_found(&id));
				};
				let mailbox_id =
					mailbox_for_sender(&state.db, organization_id, &outbound.from_email).await?;
				let first_to = outbound
					.to_emails
					.as_array()
					.and_then(|a| a.first())
					.and_then(Value::as_str)
					.map(str::to_string);
				let default_reply_to = non_empty(first_to)
					.or_else(|| non_empty(outbound.reply_to.clone()))
					.unwrap_or_else(|| outbound.from_email.clone());
				(
					mailbox_id,
					default_reply_to,
					outbound.subject,
					non_empty(Some(outbound.message_id)),
					None,
				)
			}
		};

	let resolved_thread_id = body.thread_id.clone();

	// Build reply
	let reply_to = match &body.to {
		Some(to) => to.to_value(),
		None => Value::String(default_reply_to),
	};
	let subject = reply_subject(&original_subject);

	tracing::info!(
		"[INBOX] Replying to message {id} (thread: {})",
		resolved_thread_id.as_deref().unwrap_or("undefined")
	);

	let result = proxy_send_to_mail_service(
		&state,
		&SendFromInbox {
			mailbox_id,
			organization_id: organization_id.to_string(),
			user_id: Some(ctx.user_id.clone()),
			api_key_id: ctx.api_key_id.clone(),
			to: Some(reply_to),
			subject: Some(Value::String(subject)),
			text: body.text.clone().map(Value::String),
			html: body.html.clone().map(Value::String),
			cc: body.cc.as_ref().map(|r| r.to_value()),
			bcc: body.bcc.as_ref().map(|r| r.to_value()),
			attachments: body.attachments.as_deref().map(attachments_value),
			thread_id: resolved_thread_id.map(Value::String),
			headers: reply_threading_headers(header_msg_id.as_deref(), header_refs.as_ref()),
		},
		api_key,
		cookie,
	)
	.await?;
	Ok(Json(SendEmailResponse::from_mail_service(result)?))
}
