//! `POST /v1/labels/` (routes/labels/labels.routes.ts).

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::Auth, scope::js_trim};

use super::{
	db, errors,
	models::{CreateLabelBody, LabelItem},
};
use crate::{
	extract::JsonBody,
	routes::mailboxes::db::mailbox_in_organization,
	scope::{assert_mailbox_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Create Label
///
/// Create Label
#[utoipa::path(
	post,
	path = "/v1/labels/",
	tag = "Labels",
	operation_id = "postApiInboxV1Labels",
	request_body = CreateLabelBody,
	responses(
		(status = 200, description = "Response for status 200", body = LabelItem),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn create_label(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	JsonBody(body): JsonBody<CreateLabelBody>,
) -> ApiResult<Json<LabelItem>> {
	body.validate()?;
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_mailbox_allowed(&scope, Some(&body.mailbox_id))?;

	if !mailbox_in_organization(&state.db, &body.mailbox_id, &organization_id)
		.await
		.map_err(ApiError::internal)?
	{
		return Err(crate::errors::mailbox_not_found(&body.mailbox_id));
	}

	// `input.color || "default"`.
	let color = body
		.color
		.as_deref()
		.filter(|color| !color.is_empty())
		.unwrap_or("default");
	let Some(label) = db::insert_label(
		&state.db,
		&body.mailbox_id,
		&organization_id,
		js_trim(&body.name),
		color,
	)
	.await
	.map_err(ApiError::internal)?
	else {
		return Err(errors::create_failed());
	};

	tracing::info!(label_id = %label.id, "[LABEL] Created label");
	Ok(Json(label.into()))
}
