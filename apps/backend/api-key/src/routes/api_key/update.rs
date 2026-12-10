//! `PATCH /v1/{api_key_id}`: rename a key and/or replace its restrictions.

use axum::{
	body::Bytes,
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth};

use super::{Call, UPDATE_LIMIT, key_response};
use crate::{
	app::AppState,
	audit::RequestInfo,
	credential::KeyChanges,
	errors,
	models::{ApiKeyResponse, event},
	scope, validate,
};

/// Update API key
///
/// Updates an existing API key
#[utoipa::path(
	patch,
	path = "/v1/{api_key_id}",
	tag = "API Keys",
	operation_id = "patchApiApi-keyV1ByApi_key_id",
	params(("api_key_id" = String, Path, description = "API Key identifier")),
	request_body = crate::models::UpdateApiKeyBody,
	responses(
		(status = 200, body = ApiKeyResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn update_api_key(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(api_key_id): Path<String>,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result: ApiResult<ApiKeyResponse> = async {
		validate::api_key_id(&api_key_id)?;
		let body = call.json_body(&body)?;
		let input = validate::update_body(body.as_ref())?;
		call.authorize(Some(&UPDATE_LIMIT)).await?;
		if input.name.is_none() && input.scope.is_none() {
			return Err(errors::nothing_to_update());
		}
		let organization_id = call.organization_id();
		let scope = match &input.scope {
			Some(requested) => {
				Some(scope::normalize_scope_input(&state.db, organization_id, requested).await?)
			}
			None => None,
		};
		let changes = KeyChanges {
			name: input.name.as_deref(),
			scope: scope.as_deref(),
		};
		let key = call
			.credential()
			.update(&api_key_id, organization_id, changes)
			.await?;
		key_response(&state.db, &key, event::UPDATE).await
	}
	.await;
	call.respond_audited(StatusCode::OK, "updated", result)
}
