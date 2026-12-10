//! `GET /v1/{api_key_id}`: one key, without its secret.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{Call, key_response};
use crate::{
	app::AppState,
	audit::RequestInfo,
	db, errors,
	models::{ApiKeyResponse, event},
	validate,
};

/// Retrieve API key
///
/// Retrieves an API key by its ID
#[utoipa::path(
	get,
	path = "/v1/{api_key_id}",
	tag = "API Keys",
	operation_id = "getApiApi-keyV1ByApi_key_id",
	params(("api_key_id" = String, Path, description = "API Key identifier")),
	responses(
		(status = 200, body = ApiKeyResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_api_key(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(api_key_id): Path<String>,
	request: RequestInfo,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result: ApiResult<ApiKeyResponse> = async {
		validate::api_key_id(&api_key_id)?;
		call.authorize(None).await?;
		let key = db::find_live_with_creator(&state.db, &api_key_id, call.organization_id())
			.await
			.map_err(ApiError::internal)?
			.ok_or_else(|| errors::not_found(&api_key_id))?;
		key_response(&state.db, &key, event::GET).await
	}
	.await;
	call.respond(StatusCode::OK, result)
}
