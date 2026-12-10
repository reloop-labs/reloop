//! `POST /v1/disable/{api_key_id}`: disable a key without deleting it, revoking it at once.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth};

use super::{Call, DISABLE_LIMIT, key_response};
use crate::{
	app::AppState,
	audit::RequestInfo,
	models::{ApiKeyResponse, event},
	validate,
};

/// Disable API key
///
/// Disables an API key without deleting it (soft revoke)
#[utoipa::path(
	post,
	path = "/v1/disable/{api_key_id}",
	tag = "API Keys",
	operation_id = "postApiApi-keyV1DisableByApi_key_id",
	params(("api_key_id" = String, Path, description = "API Key identifier")),
	responses(
		(status = 200, body = ApiKeyResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
		(status = 503, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn disable_api_key(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(api_key_id): Path<String>,
	request: RequestInfo,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result: ApiResult<ApiKeyResponse> = async {
		validate::api_key_id(&api_key_id)?;
		call.authorize(Some(&DISABLE_LIMIT)).await?;
		let key = call
			.credential()
			.disable(&api_key_id, call.organization_id())
			.await?;
		key_response(&state.db, &key, event::UPDATE).await
	}
	.await;
	call.respond_audited(StatusCode::OK, "disabled", result)
}
