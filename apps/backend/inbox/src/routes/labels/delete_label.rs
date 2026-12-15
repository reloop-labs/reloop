//! `DELETE /v1/labels/{id}` (routes/labels/labels.routes.ts).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{db, errors};
use crate::{
	mailstore::{access::find_mailbox, service::clear_label},
	models::SuccessResponse,
	scope::{UNRESTRICTED, assert_label_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Delete Label
///
/// Delete Label
#[utoipa::path(
	delete,
	path = "/v1/labels/{id}",
	tag = "Labels",
	operation_id = "deleteApiInboxV1LabelsById",
	params(
		("id" = String, Path),
	),
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn delete_label(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_label_allowed(&state.db, &scope, &organization_id, &id).await?;

	let Some(existing) = db::find_label(&state.db, &id, &organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::label_not_found(&id));
	};

	// Remove the label's keyword from the mailbox's messages first.
	if !existing.mailbox_id.is_empty()
		&& let Some(mailbox) = find_mailbox(
			&state.db,
			&organization_id,
			&existing.mailbox_id,
			&UNRESTRICTED,
		)
		.await?
	{
		clear_label(&state, &mailbox, &id).await?;
	}
	db::delete_label(&state.db, &id)
		.await
		.map_err(ApiError::internal)?;
	tracing::info!(label_id = %id, "[LABEL] Deleted label");
	Ok(Json(SuccessResponse::with_id(id)))
}
