//! `PATCH /v1/labels/{id}` (routes/labels/labels.routes.ts).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::Auth, scope::js_trim};

use super::{
	db, errors,
	models::{LabelItem, UpdateLabelBody},
};
use crate::{
	extract::JsonBody,
	models::now_millis,
	scope::{assert_label_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Update Label
///
/// Update Label
#[utoipa::path(
	patch,
	path = "/v1/labels/{id}",
	tag = "Labels",
	operation_id = "patchApiInboxV1LabelsById",
	params(
		("id" = String, Path),
	),
	request_body = UpdateLabelBody,
	responses(
		(status = 200, description = "Response for status 200", body = LabelItem),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_label(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
	JsonBody(body): JsonBody<UpdateLabelBody>,
) -> ApiResult<Json<LabelItem>> {
	body.validate()?;
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_label_allowed(&state.db, &scope, &organization_id, &id).await?;

	if db::find_label(&state.db, &id, &organization_id)
		.await
		.map_err(ApiError::internal)?
		.is_none()
	{
		return Err(errors::label_not_found(&id));
	}
	if body.name.is_none() && body.color.is_none() {
		return Err(crate::errors::no_values_to_set());
	}

	let Some(updated) = db::update_label(
		&state.db,
		&id,
		body.name.as_deref().map(js_trim),
		body.color.as_deref(),
		now_millis(),
	)
	.await
	.map_err(ApiError::internal)?
	else {
		return Err(errors::update_failed());
	};

	tracing::info!(label_id = %id, "[LABEL] Updated label");
	Ok(Json(updated.into()))
}
