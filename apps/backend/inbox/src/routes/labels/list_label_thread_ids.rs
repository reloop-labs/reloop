//! `GET /v1/labels/{id}/threads` (routes/labels/labels.routes.ts).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{db, errors, models::LabelThreadIds};
use crate::{
	mailstore::{access::find_mailbox, service::thread_ids_with_label},
	scope::{UNRESTRICTED, assert_label_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// List Thread IDs for Label
///
/// List Thread IDs for Label
#[utoipa::path(
	get,
	path = "/v1/labels/{id}/threads",
	tag = "Labels",
	operation_id = "getApiInboxV1LabelsByIdThreads",
	params(
		("id" = String, Path),
	),
	responses(
		(status = 200, description = "Response for status 200", body = LabelThreadIds),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_label_thread_ids(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
) -> ApiResult<Json<LabelThreadIds>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_label_allowed(&state.db, &scope, &organization_id, &id).await?;

	let Some(label) = db::find_label(&state.db, &id, &organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::label_not_found(&id));
	};
	if label.mailbox_id.is_empty() {
		return Ok(Json(LabelThreadIds { thread_ids: vec![] }));
	}
	let thread_ids = match find_mailbox(
		&state.db,
		&organization_id,
		&label.mailbox_id,
		&UNRESTRICTED,
	)
	.await?
	{
		Some(mailbox) => thread_ids_with_label(&state, &mailbox, &id).await?,
		None => vec![],
	};
	Ok(Json(LabelThreadIds { thread_ids }))
}
