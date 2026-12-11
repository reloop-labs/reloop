//! `GET /v1/{id}`.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::auth::Auth;

use super::{Call, organization_id, require_template};
use crate::{audit::RequestInfo, models::TemplateResponse, state::AppState};

/// Get template by ID
///
/// Retrieves a single template by its ID
#[utoipa::path(
	get,
	path = "/v1/{id}",
	tag = "Templates",
	operation_id = "getApiTemplateV1ById",
	params(("id" = String, Path, description = "Template ID")),
	responses(
		(status = 200, body = TemplateResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_template(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = require_template(&state.db, &id, organization_id(&ctx))
		.await
		.map(TemplateResponse::from);
	call.respond(result)
}
