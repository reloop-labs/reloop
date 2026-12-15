//! `GET /v1/messages/{id}/attachments/{attachmentId}`
//! (routes/messages/get-message-attachment).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};
use serde_json::Number;

use super::{db, errors, models::MessageAttachmentResponse, organization_id};
use crate::{
	attachments::attachment_download_url,
	mailstore::{ids::parse_message_id, service},
	models::{iso, iso_naive},
	outbound_attachments::map_email_log_attachments,
	scope::{self, assert_message_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Get Message Attachment
///
/// Retrieve attachment details of a message
#[utoipa::path(
	get,
	path = "/v1/messages/{id}/attachments/{attachmentId}",
	tag = "Messages",
	operation_id = "getApiInboxV1MessagesByIdAttachmentsByAttachmentId",
	params(
		("id" = String, Path, description = "Message ID"),
		("attachmentId" = String, Path, description = "Attachment ID"),
	),
	responses(
		(status = 200, description = "Response for status 200", body = MessageAttachmentResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_message_attachment(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path((id, attachment_id)): Path<(String, String)>,
) -> ApiResult<Json<MessageAttachmentResponse>> {
	let organization_id = organization_id(&ctx);
	let scope =
		resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	assert_message_allowed(&state.db, &scope, organization_id, &id).await?;
	get_message_attachment_controller(&state, &id, &attachment_id, organization_id)
		.await
		.map(Json)
}

/// `getMessageAttachmentController`.
async fn get_message_attachment_controller(
	state: &AppState,
	message_id: &str,
	attachment_id: &str,
	organization_id: &str,
) -> ApiResult<MessageAttachmentResponse> {
	// Mail in the Dovecot store.
	if parse_message_id(message_id).is_some() {
		let info = service::get_message_attachment_info(
			state,
			organization_id,
			&scope::UNRESTRICTED,
			message_id,
			attachment_id,
		)
		.await?
		.ok_or_else(|| errors::attachment_not_found(message_id, attachment_id))?;
		return Ok(MessageAttachmentResponse {
			download_url: attachment_download_url(message_id, &info.id),
			id: info.id,
			filename: info.filename,
			content_type: info.content_type,
			size: Number::from(info.size),
			storage_path: info.storage_path,
			content_disposition: info.content_disposition,
			content_id: info.content_id,
			created_at: iso(&info.created_at),
		});
	}

	// Sent mail recorded in the email log (eml_ IDs).
	let (attachments, created_at) =
		db::email_log_attachments(&state.db, message_id, organization_id)
			.await?
			.ok_or_else(|| errors::message_not_found(message_id))?;
	let attachment = map_email_log_attachments(attachments.as_ref())
		.into_iter()
		.find(|att| att.id == attachment_id)
		.ok_or_else(|| errors::attachment_not_found(message_id, attachment_id))?;
	Ok(MessageAttachmentResponse {
		download_url: attachment_download_url(message_id, &attachment.id),
		id: attachment.id,
		filename: attachment.filename,
		content_type: attachment.content_type,
		size: attachment.size,
		storage_path: attachment.storage_path,
		content_disposition: attachment.content_disposition,
		content_id: attachment.content_id,
		created_at: iso_naive(&created_at),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn response_keeps_schema_order() {
		let body = MessageAttachmentResponse {
			id: "outatt_0".into(),
			filename: "a.pdf".into(),
			content_type: "application/pdf".into(),
			size: Number::from(12),
			storage_path: "uploads/a.pdf".into(),
			content_disposition: Some("attachment".into()),
			content_id: None,
			download_url: attachment_download_url("eml_1", "outatt_0"),
			created_at: "2026-01-02T03:04:05.006Z".into(),
		};
		assert_eq!(
			serde_json::to_string(&body).unwrap(),
			r#"{"id":"outatt_0","filename":"a.pdf","contentType":"application/pdf","size":12,"storagePath":"uploads/a.pdf","contentDisposition":"attachment","contentId":null,"downloadUrl":"/api/inbox/v1/messages/eml_1/attachments/outatt_0/content","createdAt":"2026-01-02T03:04:05.006Z"}"#
		);
	}
}
