//! `GET /v1/{id}/versions`.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
};

use super::super::{Call, organization_id, require_template};
use crate::{audit::RequestInfo, db, models::VersionResponse, state::AppState};

/// List Template
///
/// Returns all saved versions for a template, ordered newest first
#[utoipa::path(
	get,
	path = "/v1/{id}/versions",
	tag = "Templates",
	operation_id = "getApiTemplateV1ByIdVersions",
	params(("id" = String, Path, description = "Template ID")),
	responses(
		(status = 200, body = Vec<VersionResponse>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_versions(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = list(&state, &ctx, &id).await;
	call.respond(result)
}

async fn list(state: &AppState, ctx: &AuthContext, id: &str) -> ApiResult<Vec<VersionResponse>> {
	require_template(&state.db, id, organization_id(ctx)).await?;
	let versions = db::list_versions(&state.db, id)
		.await
		.map_err(ApiError::internal)?;
	Ok(versions
		.into_iter()
		.map(|(row, author)| VersionResponse::new(row, author))
		.collect())
}
