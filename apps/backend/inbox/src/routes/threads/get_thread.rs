//! `GET /v1/threads/{id}` (routes/threads/get-thread).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::models::ThreadDetailResponse;
use crate::{
	mailstore::service::get_thread as get,
	scope::{UNRESTRICTED, assert_thread_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Get Thread
///
/// Retrieve a specific thread by ID, including its conversation messages and attachments
#[utoipa::path(
	get,
	path = "/v1/threads/{id}",
	tag = "Threads",
	operation_id = "getApiInboxV1ThreadsById",
	params(
		("id" = String, Path, description = "Thread ID"),
	),
	responses(
		(status = 200, description = "Response for status 200", body = ThreadDetailResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_thread(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
) -> ApiResult<Json<ThreadDetailResponse>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_thread_allowed(&state.db, &scope, &organization_id, &id).await?;
	let detail = get(&state, &organization_id, &UNRESTRICTED, &id).await?;
	Ok(Json(detail.into()))
}
