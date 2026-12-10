//! `POST /v1/enable/{api_key_id}`: re-enable a disabled key.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth};

use super::{Call, ENABLE_LIMIT, key_response};
use crate::{
	app::AppState,
	audit::RequestInfo,
	models::{ApiKeyResponse, event},
	validate,
};

/// Enable API key
///
/// Enables a previously disabled API key
#[utoipa::path(
	post,
	path = "/v1/enable/{api_key_id}",
	tag = "API Keys",
	operation_id = "postApiApi-keyV1EnableByApi_key_id",
	params(("api_key_id" = String, Path, description = "API Key identifier")),
	responses(
		(status = 200, body = ApiKeyResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn enable_api_key(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(api_key_id): Path<String>,
	request: RequestInfo,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result: ApiResult<ApiKeyResponse> = async {
		validate::api_key_id(&api_key_id)?;
		call.authorize(Some(&ENABLE_LIMIT)).await?;
		let key = call
			.credential()
			.enable(&api_key_id, call.organization_id())
			.await?;
		key_response(&state.db, &key, event::UPDATE).await
	}
	.await;
	call.respond_audited(StatusCode::OK, "enabled", result)
}
