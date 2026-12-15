//! `DELETE /v1/threads/{id}` (routes/threads/delete-thread).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use crate::{
	mailstore::service::remove_thread,
	models::SuccessResponse,
	scope::{UNRESTRICTED, assert_thread_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Delete Thread
///
/// Permanently delete a thread and all of its conversation logs
#[utoipa::path(
	delete,
	path = "/v1/threads/{id}",
	tag = "Threads",
	operation_id = "deleteApiInboxV1ThreadsById",
	params(
		("id" = String, Path, description = "Thread ID"),
	),
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn delete_thread(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_thread_allowed(&state.db, &scope, &organization_id, &id).await?;
	remove_thread(&state, &organization_id, &UNRESTRICTED, &id).await?;
	Ok(Json(SuccessResponse::ok()))
}
