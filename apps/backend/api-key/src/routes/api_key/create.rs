//! `POST /v1`: create a key. The plaintext key is in this response only.

use axum::{body::Bytes, extract::State, http::StatusCode, response::Response};
use reloop_service::{ApiResult, auth::Auth};

use super::{CREATE_LIMIT, Call, key_with_secret_response};
use crate::{
	app::AppState,
	audit::RequestInfo,
	models::{ApiKeyWithKeyResponse, event},
	scope, validate,
};

/// Create API Key
///
/// Creates a new API key
#[utoipa::path(
	post,
	path = "/v1/",
	tag = "API Keys",
	operation_id = "postApiApi-keyV1",
	request_body = crate::models::CreateApiKeyBody,
	responses(
		(status = 201, body = ApiKeyWithKeyResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn create_api_key(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result: ApiResult<ApiKeyWithKeyResponse> = async {
		let body = call.json_body(&body)?;
		let input = validate::create_body(body.as_ref())?;
		call.authorize(Some(&CREATE_LIMIT)).await?;
		let organization_id = call.organization_id();
		let requested_scope = input.scope.as_deref().unwrap_or_default();
		let scope =
			scope::normalize_scope_input(&state.db, organization_id, requested_scope).await?;
		let created = call
			.credential()
			.create(organization_id, &ctx.user_id, &input.name, &scope)
			.await?;
		Ok(key_with_secret_response(created, event::CREATE))
	}
	.await;
	call.respond_audited(StatusCode::CREATED, "created", result)
}
