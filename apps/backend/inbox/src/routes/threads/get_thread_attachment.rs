//! `GET /v1/threads/{id}/attachments/{attachmentId}`
//! (routes/threads/get-thread-attachment).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::{errors, models::ThreadAttachmentResponse};
use crate::{
	mailstore::service::get_thread_attachment_info,
	scope::{UNRESTRICTED, assert_thread_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Get Thread Attachment
///
/// Retrieve an attachment within a specific thread conversation
#[utoipa::path(
	get,
	path = "/v1/threads/{id}/attachments/{attachmentId}",
	tag = "Threads",
	operation_id = "getApiInboxV1ThreadsByIdAttachmentsByAttachmentId",
	params(
		("id" = String, Path, description = "Thread ID"),
		("attachmentId" = String, Path, description = "Attachment ID"),
	),
	responses(
		(status = 200, description = "Response for status 200", body = ThreadAttachmentResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_thread_attachment(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path((id, attachment_id)): Path<(String, String)>,
) -> ApiResult<Json<ThreadAttachmentResponse>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_thread_allowed(&state.db, &scope, &organization_id, &id).await?;

	let Some((info, message_id)) =
		get_thread_attachment_info(&state, &organization_id, &UNRESTRICTED, &id, &attachment_id)
			.await?
	else {
		return Err(errors::attachment_not_found(&attachment_id, &id));
	};
	Ok(Json(ThreadAttachmentResponse::new(info, &message_id)))
}
