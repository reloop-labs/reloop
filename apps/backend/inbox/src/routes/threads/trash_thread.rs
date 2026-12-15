//! `POST /v1/threads/{id}/trash` (routes/threads/trash-thread).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use crate::{
	mailstore::{service::thread_action, threads::ThreadAction},
	models::SuccessResponse,
	scope::{UNRESTRICTED, assert_thread_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Move Thread to Trash
///
/// Soft-delete a thread by moving it to the trash folder
#[utoipa::path(
	post,
	path = "/v1/threads/{id}/trash",
	tag = "Threads",
	operation_id = "postApiInboxV1ThreadsByIdTrash",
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
pub async fn trash_thread(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_thread_allowed(&state.db, &scope, &organization_id, &id).await?;
	thread_action(
		&state,
		&organization_id,
		&UNRESTRICTED,
		&id,
		ThreadAction::Trash,
	)
	.await?;
	Ok(Json(SuccessResponse {
		status: Some("trash".to_string()),
		..SuccessResponse::with_id(id)
	}))
}
