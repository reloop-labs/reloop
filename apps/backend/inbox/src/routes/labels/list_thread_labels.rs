//! `GET /v1/labels/threads/{threadId}` (routes/labels/labels.routes.ts).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{db, models::LabelItem};
use crate::{
	mailstore::service::thread_label_ids,
	scope::{UNRESTRICTED, assert_thread_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// List Thread Labels
///
/// List Thread Labels
#[utoipa::path(
	get,
	path = "/v1/labels/threads/{threadId}",
	tag = "Labels",
	operation_id = "getApiInboxV1LabelsThreadsByThreadId",
	params(
		("threadId" = String, Path),
	),
	responses(
		(status = 200, description = "Response for status 200", body = Vec<LabelItem>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_thread_labels(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(thread_id): Path<String>,
) -> ApiResult<Json<Vec<LabelItem>>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_thread_allowed(&state.db, &scope, &organization_id, &thread_id).await?;

	let (_, label_ids) =
		thread_label_ids(&state, &organization_id, &UNRESTRICTED, &thread_id).await?;
	if label_ids.is_empty() {
		return Ok(Json(vec![]));
	}
	let labels = db::labels_by_ids(&state.db, &organization_id, &label_ids)
		.await
		.map_err(ApiError::internal)?;
	Ok(Json(labels.into_iter().map(Into::into).collect()))
}
