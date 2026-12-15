//! `POST /v1/labels/threads/{threadId}/unassign` (routes/labels/labels.routes.ts).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::models::ThreadLabelBody;
use crate::{
	extract::JsonBody,
	mailstore::service::set_thread_label,
	models::SuccessResponse,
	scope::{UNRESTRICTED, assert_thread_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Unassign Label from Thread
///
/// Unassign Label from Thread
#[utoipa::path(
	post,
	path = "/v1/labels/threads/{threadId}/unassign",
	tag = "Labels",
	operation_id = "postApiInboxV1LabelsThreadsByThreadIdUnassign",
	params(
		("threadId" = String, Path),
	),
	request_body = ThreadLabelBody,
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn unassign_label(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(thread_id): Path<String>,
	JsonBody(body): JsonBody<ThreadLabelBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_thread_allowed(&state.db, &scope, &organization_id, &thread_id).await?;
	set_thread_label(
		&state,
		&organization_id,
		&UNRESTRICTED,
		&thread_id,
		&body.label_id,
		false,
	)
	.await?;
	tracing::info!(label_id = %body.label_id, thread_id = %thread_id, "[LABEL] Unassigned label from thread");
	Ok(Json(SuccessResponse::ok()))
}
