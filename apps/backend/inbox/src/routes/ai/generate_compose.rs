//! `POST /v1/ai/compose` (routes/ai/ai.routes.ts).

use axum::{extract::State, response::Response};
use reloop_service::{ApiResult, auth::Auth};

use super::{controllers, models::ComposeBody};
use crate::{extract::JsonBody, state::AppState};

/// Generate Compose (stream)
///
/// Stream a plain-text email body draft from a prompt and compose context — sender identity, recipients, subject, tone. Prompt optional when subject/recipients are present (text/plain)
#[utoipa::path(
	post,
	path = "/v1/ai/compose",
	tag = "AI",
	operation_id = "postApiInboxV1AiCompose",
	request_body = ComposeBody,
	responses(
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn generate_compose(
	Auth(_ctx): Auth,
	State(state): State<AppState>,
	JsonBody(body): JsonBody<ComposeBody>,
) -> ApiResult<Response> {
	controllers::generate_compose(&state, &body)
}
