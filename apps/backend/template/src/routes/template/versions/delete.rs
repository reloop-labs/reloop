//! `DELETE /v1/{id}/versions/{versionId}`.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
};

use super::super::{Call, organization_id};
use crate::{
	audit::{self, RequestInfo},
	db, errors,
	models::VersionResponse,
	state::AppState,
	validate,
};

/// Delete template version
///
/// Deletes a specific version of a template if it is not the active version
#[utoipa::path(
	delete,
	path = "/v1/{id}/versions/{versionId}",
	tag = "Templates",
	operation_id = "deleteApiTemplateV1ByIdVersionsByVersionId",
	params(
		("id" = String, Path, description = "Template ID"),
		("versionId" = String, Path, description = "Version ID"),
	),
	responses(
		(status = 200, body = VersionResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn delete_version(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path((id, version_id)): Path<(String, String)>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = delete(&state, &ctx, &id, &version_id).await;
	call.respond_audited(&audit::TEMPLATE_VERSION, "deleted", result)
}

async fn delete(
	state: &AppState,
	ctx: &AuthContext,
	template_id: &str,
	version_id: &str,
) -> ApiResult<VersionResponse> {
	validate::path_id("id", template_id)?;
	validate::path_id("versionId", version_id)?;
	let internal = |error: sqlx::Error| ApiError::internal(error);
	let mut tx = state.db.begin().await.map_err(internal)?;
	// Locked, so a concurrent publish cannot make this version the active
	// one between the check and the delete.
	let template = db::lock_template(&mut tx, template_id, organization_id(ctx))
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::not_found(template_id))?;
	let version = db::find_version(&mut *tx, version_id, template_id)
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::version_not_found_by_id(version_id))?;
	if template.current_version == Some(version.version) {
		return Err(errors::delete_failed(
			"Cannot delete the active template version.",
		));
	}
	let deleted = db::delete_version(&mut *tx, version_id, template_id)
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::delete_failed("Failed to delete template version."))?;
	tx.commit().await.map_err(internal)?;
	Ok(VersionResponse::new(deleted, None))
}
