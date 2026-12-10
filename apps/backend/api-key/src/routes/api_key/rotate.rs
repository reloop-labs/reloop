//! `POST /v1/rotate/{api_key_id}`: replace a key's secret, keeping its id
//! and settings. The old secret stops working immediately.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth};

use super::{Call, ROTATE_LIMIT, key_with_secret_response};
use crate::{
	app::AppState,
	audit::RequestInfo,
	models::{ApiKeyWithKeyResponse, event},
	validate,
};

/// Rotate API key
///
/// Generates a new secret for the API key while keeping the same ID
#[utoipa::path(
	post,
	path = "/v1/rotate/{api_key_id}",
	tag = "API Keys",
	operation_id = "postApiApi-keyV1RotateByApi_key_id",
	params(("api_key_id" = String, Path, description = "API Key identifier")),
	responses(
		(status = 200, body = ApiKeyWithKeyResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
		(status = 503, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn rotate_api_key(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(api_key_id): Path<String>,
	request: RequestInfo,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result: ApiResult<ApiKeyWithKeyResponse> = async {
		validate::api_key_id(&api_key_id)?;
		call.authorize(Some(&ROTATE_LIMIT)).await?;
		let rotated = call
			.credential()
			.rotate(&api_key_id, call.organization_id())
			.await?;
		Ok(key_with_secret_response(rotated, event::UPDATE))
	}
	.await;
	call.respond_audited(StatusCode::OK, "rotated", result)
}
