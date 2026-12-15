//! `DELETE /v1/messages/{id}` (routes/messages/delete-message).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::organization_id;
use crate::{
	mailstore::service,
	models::SuccessResponse,
	scope::{self, assert_message_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Delete Message
///
/// Permanently delete an email message
#[utoipa::path(
	delete,
	path = "/v1/messages/{id}",
	tag = "Messages",
	operation_id = "deleteApiInboxV1MessagesById",
	params(
		("id" = String, Path, description = "Message ID"),
	),
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn delete_message(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = organization_id(&ctx);
	let scope =
		resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	assert_message_allowed(&state.db, &scope, organization_id, &id).await?;
	service::delete_message(&state, organization_id, &scope::UNRESTRICTED, &id).await?;
	Ok(Json(SuccessResponse::ok()))
}
