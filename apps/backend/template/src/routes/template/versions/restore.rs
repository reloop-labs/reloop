//! `POST /v1/{id}/versions/{versionId}/restore`.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
};
use serde_json::Value;

use super::super::{Call, organization_id};
use crate::{
	audit::{self, RequestInfo},
	db::{self, TemplatePatch},
	errors,
	models::TemplateResponse,
	state::AppState,
	validate,
};

/// Restore template version
///
/// Restores a template to a specific historical version
#[utoipa::path(
	post,
	path = "/v1/{id}/versions/{versionId}/restore",
	tag = "Templates",
	operation_id = "postApiTemplateV1ByIdVersionsByVersionIdRestore",
	params(
		("id" = String, Path, description = "Template ID"),
		("versionId" = String, Path, description = "Version ID"),
	),
	responses(
		(status = 200, body = TemplateResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn restore_version(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path((id, version_id)): Path<(String, String)>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = restore(&state, &ctx, &id, &version_id).await;
	call.respond_audited(&audit::TEMPLATE, "restored", result)
}

async fn restore(
	state: &AppState,
	ctx: &AuthContext,
	template_id: &str,
	version_id: &str,
) -> ApiResult<TemplateResponse> {
	validate::path_id("id", template_id)?;
	validate::path_id("versionId", version_id)?;
	let organization_id = organization_id(ctx);
	let internal = |error: sqlx::Error| ApiError::internal(error);
	let mut tx = state.db.begin().await.map_err(internal)?;
	db::lock_template(&mut tx, template_id, organization_id)
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::not_found(template_id))?;
	let version = db::find_version(&mut *tx, version_id, template_id)
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::version_not_found_by_id(version_id))?;
	let patch = TemplatePatch {
		content: Some(version.content),
		// `version.subject || undefined`: an empty subject leaves it alone.
		subject: version.subject.filter(|s| !s.is_empty()),
		variables: Some(match version.variables {
			Some(Value::Null) | None => Value::Array(Vec::new()),
			Some(variables) => variables,
		}),
		current_version: Some(version.version),
		..TemplatePatch::default()
	};
	let row = db::update_template(&mut *tx, template_id, organization_id, &patch)
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::restore_failed(template_id, version_id))?;
	tx.commit().await.map_err(internal)?;
	Ok(row.into())
}
