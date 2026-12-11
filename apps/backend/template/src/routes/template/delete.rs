//! `DELETE /v1/{id}`: soft delete.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
};

use super::{Call, organization_id, require_template};
use crate::{
	audit::{self, RequestInfo},
	db,
	models::DeleteTemplateResponse,
	state::AppState,
};

/// Delete template
///
/// Soft deletes a template
#[utoipa::path(
	delete,
	path = "/v1/{id}",
	tag = "Templates",
	operation_id = "deleteApiTemplateV1ById",
	params(("id" = String, Path, description = "Template ID")),
	responses(
		(status = 200, body = DeleteTemplateResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn delete_template(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = delete(&state, &ctx, &id).await;
	call.respond_audited(&audit::TEMPLATE, "deleted", result)
}

async fn delete(
	state: &AppState,
	ctx: &AuthContext,
	id: &str,
) -> ApiResult<DeleteTemplateResponse> {
	let organization_id = organization_id(ctx);
	require_template(&state.db, id, organization_id).await?;
	let deleted = db::soft_delete(&state.db, id, organization_id)
		.await
		.map_err(ApiError::internal)?;
	if deleted.is_some() {
		// Close the editor's sockets and drop the collaborative document,
		// which TS left behind (porting plan §5.14). Best effort.
		let hub = state.collab.clone();
		let redis = state.redis.clone();
		let template_id = id.to_string();
		tokio::spawn(async move {
			if let Err(error) = hub.template_deleted(&redis, &template_id).await {
				tracing::warn!(template_id, error = %format!("{error:#}"), "Failed to drop the deleted template's collaborative document");
			}
		});
	}
	Ok(DeleteTemplateResponse {
		success: true,
		id: deleted,
	})
}
