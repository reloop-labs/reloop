//! `DELETE /v1/{api_key_id}`: soft-delete a key and revoke it.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth};

use super::{Call, DELETE_LIMIT};
use crate::{
	app::AppState,
	audit::RequestInfo,
	models::{DeleteApiKeyResponse, OBJECT, event},
	validate,
};

/// Delete API key
///
/// Deletes an API key
#[utoipa::path(
	delete,
	path = "/v1/{api_key_id}",
	tag = "API Keys",
	operation_id = "deleteApiApi-keyV1ByApi_key_id",
	params(("api_key_id" = String, Path, description = "API Key identifier")),
	responses(
		(status = 200, body = DeleteApiKeyResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
		(status = 503, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn delete_api_key(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(api_key_id): Path<String>,
	request: RequestInfo,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result: ApiResult<DeleteApiKeyResponse> = async {
		validate::api_key_id(&api_key_id)?;
		call.authorize(Some(&DELETE_LIMIT)).await?;
		call.credential()
			.delete(&api_key_id, call.organization_id())
			.await?;
		Ok(DeleteApiKeyResponse {
			id: api_key_id.clone(),
			message: "API key deleted successfully",
			object: OBJECT,
			event: event::DELETE,
		})
	}
	.await;
	call.respond_audited(StatusCode::OK, "deleted", result)
}
