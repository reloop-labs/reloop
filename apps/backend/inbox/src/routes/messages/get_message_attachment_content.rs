//! `GET /v1/messages/{id}/attachments/{attachmentId}/content`
//! (routes/messages/get-message-attachment-content; the controller lives in
//! get-message-attachment.controllers.ts).

use axum::{
	extract::{Path, State},
	http::{HeaderValue, StatusCode, header},
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, ApiResult, auth::Auth, scope::js_trim};

use super::{db, errors, models::AttachmentContentQuery, organization_id};
use crate::{
	attachment_response::attachment_response,
	attachments::encode_uri_component,
	extract::QueryParams,
	mailstore::{ids::parse_message_id, service},
	outbound_attachments::map_email_log_attachments,
	scope::{self, assert_message_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Download Message Attachment
///
/// Download the raw bytes of a message attachment. Received attachments are returned directly; attachments on sent messages redirect to the stored file.
#[utoipa::path(
	get,
	path = "/v1/messages/{id}/attachments/{attachmentId}/content",
	tag = "Messages",
	operation_id = "getApiInboxV1MessagesByIdAttachmentsByAttachmentIdContent",
	params(
		("id" = String, Path, description = "Message ID"),
		("attachmentId" = String, Path, description = "Attachment ID"),
		("inline" = Option<String>, Query, description = "Set to `true` to render images inline instead of downloading. Non-image files always download."),
	),
	responses(
		(status = 200, description = "The attachment file", content_type = "application/octet-stream", body = Vec<u8>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_message_attachment_content(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path((id, attachment_id)): Path<(String, String)>,
	QueryParams(query): QueryParams<AttachmentContentQuery>,
) -> ApiResult<Response> {
	let organization_id = organization_id(&ctx);
	let scope =
		resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	assert_message_allowed(&state.db, &scope, organization_id, &id).await?;
	get_message_attachment_content_controller(
		&state,
		&id,
		&attachment_id,
		organization_id,
		query.inline.as_deref() == Some("true"),
	)
	.await
}

/// `getMessageAttachmentContentController`: stream an attachment's bytes.
/// Mail in Dovecot is read from the message source; email-log attachments
/// redirect to where the upload lives.
async fn get_message_attachment_content_controller(
	state: &AppState,
	message_id: &str,
	attachment_id: &str,
	organization_id: &str,
	inline: bool,
) -> ApiResult<Response> {
	if parse_message_id(message_id).is_some() {
		let file = service::get_message_attachment_content(
			state,
			organization_id,
			&scope::UNRESTRICTED,
			message_id,
			attachment_id,
		)
		.await?
		.ok_or_else(|| errors::attachment_not_found(message_id, attachment_id))?;
		return Ok(attachment_response(file, inline));
	}

	let (attachments, _) = db::email_log_attachments(&state.db, message_id, organization_id)
		.await?
		.ok_or_else(|| errors::message_not_found(message_id))?;
	let attachment = map_email_log_attachments(attachments.as_ref())
		.into_iter()
		.find(|att| att.id == attachment_id);
	let path = attachment
		.as_ref()
		.map(|att| js_trim(&att.storage_path))
		.filter(|path| !path.is_empty())
		.ok_or_else(|| errors::attachment_not_found(message_id, attachment_id))?;
	let location = redirect_location(path);
	// `new Response(null, { headers: { location } })` throws on a value that
	// is not a valid header.
	let location = HeaderValue::from_str(&location).map_err(ApiError::internal)?;
	Ok((StatusCode::FOUND, [(header::LOCATION, location)]).into_response())
}

/// Absolute `http(s)` URLs as stored, otherwise the upload service's file
/// content endpoint.
fn redirect_location(path: &str) -> String {
	let lower = path.get(..8).unwrap_or(path).to_ascii_lowercase();
	if lower.starts_with("http://") || lower.starts_with("https://") {
		path.to_string()
	} else {
		format!(
			"/api/upload/v1/files/content?path={}",
			encode_uri_component(path)
		)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn redirects_to_urls_or_the_upload_service() {
		assert_eq!(
			redirect_location("HTTPS://cdn.example.com/a.pdf"),
			"HTTPS://cdn.example.com/a.pdf"
		);
		assert_eq!(redirect_location("http://x/y"), "http://x/y");
		assert_eq!(
			redirect_location("uploads/2026/a b.pdf"),
			"/api/upload/v1/files/content?path=uploads%2F2026%2Fa%20b.pdf"
		);
		assert_eq!(
			redirect_location("httpx://a"),
			"/api/upload/v1/files/content?path=httpx%3A%2F%2Fa"
		);
	}
}
