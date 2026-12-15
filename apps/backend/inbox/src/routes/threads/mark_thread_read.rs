//! `PATCH /v1/threads/{id}/read` (routes/threads/mark-thread-read).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::models::MarkThreadReadBody;
use crate::{
	extract::JsonBody,
	mailstore::{service::thread_action, threads::ThreadAction},
	models::SuccessResponse,
	scope::{UNRESTRICTED, assert_thread_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Mark Thread Read
///
/// Direct endpoint to update read/unread status of a thread
#[utoipa::path(
	patch,
	path = "/v1/threads/{id}/read",
	tag = "Threads",
	operation_id = "patchApiInboxV1ThreadsByIdRead",
	params(
		("id" = String, Path, description = "Thread ID"),
	),
	request_body = MarkThreadReadBody,
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn mark_thread_read(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
	JsonBody(body): JsonBody<MarkThreadReadBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_thread_allowed(&state.db, &scope, &organization_id, &id).await?;
	let action = if body.is_read {
		ThreadAction::Read
	} else {
		ThreadAction::Unread
	};
	thread_action(&state, &organization_id, &UNRESTRICTED, &id, action).await?;
	Ok(Json(SuccessResponse {
		is_read: Some(body.is_read),
		..SuccessResponse::with_id(id)
	}))
}
