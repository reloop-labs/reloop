//! `PATCH /v1/threads/{id}` (routes/threads/update-thread).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::models::{UpdateThreadBody, patch_status_str};
use crate::{
	extract::JsonBody,
	mailstore::service::{ThreadPatch, update_thread as update},
	models::SuccessResponse,
	scope::{UNRESTRICTED, assert_thread_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Update Thread
///
/// Update thread-wide attributes like read/starred/important status or workflow state
#[utoipa::path(
	patch,
	path = "/v1/threads/{id}",
	tag = "Threads",
	operation_id = "patchApiInboxV1ThreadsById",
	params(
		("id" = String, Path, description = "Thread ID"),
	),
	request_body = UpdateThreadBody,
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_thread(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
	JsonBody(body): JsonBody<UpdateThreadBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_thread_allowed(&state.db, &scope, &organization_id, &id).await?;

	let patch = ThreadPatch {
		is_read: body.is_read,
		is_starred: body.is_starred,
		is_important: body.is_important,
		is_pinned: body.is_pinned,
		status: body.status,
	};
	if patch == ThreadPatch::default() {
		return Ok(Json(SuccessResponse {
			message: Some("No changes".to_string()),
			..SuccessResponse::with_id(id)
		}));
	}
	update(&state, &organization_id, &UNRESTRICTED, &id, &patch).await?;
	// `{ success, id, ...changes }`, in the schema's order.
	Ok(Json(SuccessResponse {
		is_read: patch.is_read,
		is_starred: patch.is_starred,
		is_important: patch.is_important,
		is_pinned: patch.is_pinned,
		status: patch.status.map(|s| patch_status_str(s).to_string()),
		..SuccessResponse::with_id(id)
	}))
}
