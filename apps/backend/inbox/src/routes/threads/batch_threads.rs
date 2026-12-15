//! `POST /v1/threads/batch` (routes/threads/batch-threads).

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth};

use super::models::{BatchThreadsBody, BatchThreadsResponse};
use crate::{
	extract::JsonBody,
	mailstore::{service::thread_action, threads::ThreadAction},
	scope::{UNRESTRICTED, assert_threads_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Batch Thread Actions
///
/// Apply archive, trash, restore, star, read, important, or spam actions to multiple threads
#[utoipa::path(
	post,
	path = "/v1/threads/batch",
	tag = "Threads",
	operation_id = "postApiInboxV1ThreadsBatch",
	request_body = BatchThreadsBody,
	responses(
		(status = 200, description = "Response for status 200", body = BatchThreadsResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn batch_threads(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	JsonBody(body): JsonBody<BatchThreadsBody>,
) -> ApiResult<Json<BatchThreadsResponse>> {
	body.validate()?;
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_threads_allowed(&state.db, &scope, &organization_id, &body.ids).await?;

	let action = ThreadAction::from(body.action);
	let mut found_ids = Vec::new();
	for id in body.ids {
		match thread_action(&state, &organization_id, &UNRESTRICTED, &id, action).await {
			Ok(()) => found_ids.push(id),
			// Unknown threads are skipped, as before; anything else is a real failure.
			Err(error) if error.status == 404 => {}
			Err(error) => return Err(error),
		}
	}
	Ok(Json(BatchThreadsResponse {
		success: true,
		ids: found_ids,
		action: action.as_str().to_string(),
	}))
}
