//! `PATCH /v1/messages/{id}/read` (routes/messages/mark-message-read).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::{models::MarkReadBody, organization_id, update_message::update_message_controller};
use crate::{
	extract::JsonBody,
	mailstore::service::MessagePatch,
	models::SuccessResponse,
	scope::{assert_message_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Mark Message Read
///
/// Direct endpoint to update read/unread status of a message
#[utoipa::path(
	patch,
	path = "/v1/messages/{id}/read",
	tag = "Messages",
	operation_id = "patchApiInboxV1MessagesByIdRead",
	params(
		("id" = String, Path, description = "Message ID"),
	),
	request_body = MarkReadBody,
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn mark_message_read(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
	JsonBody(body): JsonBody<MarkReadBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = organization_id(&ctx);
	let scope =
		resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	assert_message_allowed(&state.db, &scope, organization_id, &id).await?;
	// markMessageReadController.
	let patch = MessagePatch {
		is_read: Some(body.is_read),
		..MessagePatch::default()
	};
	update_message_controller(&state, &id, organization_id, patch)
		.await
		.map(Json)
}
