//! `PATCH /v1/threads/{id}/star` (routes/threads/toggle-thread-star).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::models::ToggleThreadStarBody;
use crate::{
	extract::JsonBody,
	mailstore::{service::thread_action, threads::ThreadAction},
	models::SuccessResponse,
	scope::{UNRESTRICTED, assert_thread_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Toggle Thread Star
///
/// Direct endpoint to toggle starred status of a thread
#[utoipa::path(
	patch,
	path = "/v1/threads/{id}/star",
	tag = "Threads",
	operation_id = "patchApiInboxV1ThreadsByIdStar",
	params(
		("id" = String, Path, description = "Thread ID"),
	),
	request_body = ToggleThreadStarBody,
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn toggle_thread_star(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
	JsonBody(body): JsonBody<ToggleThreadStarBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_thread_allowed(&state.db, &scope, &organization_id, &id).await?;
	let action = if body.is_starred {
		ThreadAction::Star
	} else {
		ThreadAction::Unstar
	};
	thread_action(&state, &organization_id, &UNRESTRICTED, &id, action).await?;
	Ok(Json(SuccessResponse {
		is_starred: Some(body.is_starred),
		..SuccessResponse::with_id(id)
	}))
}
