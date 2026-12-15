//! `POST /v1/messages/pending/{id}/cancel` (routes/messages/cancel-pending).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::{db, errors};
use crate::{
	models::{SuccessResponse, now_millis},
	scope,
	state::AppState,
};

/// Cancel Pending Send
///
/// Cancel a scheduled or undo-window pending outbound email before it is sent
#[utoipa::path(
	post,
	path = "/v1/messages/pending/{id}/cancel",
	tag = "Messages",
	operation_id = "postApiInboxV1MessagesPendingByIdCancel",
	params(
		("id" = String, Path),
	),
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn cancel_pending(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope =
		scope::resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	scope::assert_pending_send_allowed(&state.db, &scope, organization_id, &id).await?;

	let Some(status) = db::pending_status(&state.db, &id, organization_id).await? else {
		return Err(errors::pending_not_found(&id));
	};
	if status != "pending" {
		return Err(errors::cannot_cancel(&id, &status));
	}

	if db::cancel_pending(&state.db, &id, now_millis())
		.await?
		.is_none()
	{
		return Err(errors::cancel_failed());
	}

	tracing::info!("[PENDING] Cancelled pending outbound {id}");
	Ok(Json(SuccessResponse::with_id(id)))
}
