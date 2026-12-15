//! `POST /v1/ai/reply` (routes/ai/ai.routes.ts).

use axum::{extract::State, response::Response};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{controllers, models::ReplyBody};
use crate::{
	extract::{JsonBody, field_error},
	js::len16,
	scope,
	state::AppState,
};

/// Generate Reply (stream)
///
/// Stream a plain-text reply draft from thread context (text/plain)
#[utoipa::path(
	post,
	path = "/v1/ai/reply",
	tag = "AI",
	operation_id = "postApiInboxV1AiReply",
	request_body = ReplyBody,
	responses(
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn generate_reply(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	JsonBody(body): JsonBody<ReplyBody>,
) -> ApiResult<Response> {
	// `threadId: t.String({ minLength: 1 })`.
	if len16(&body.thread_id) < 1 {
		return Err(ApiError::validation(
			"body",
			vec![field_error(
				"/threadId",
				"Expected string length greater or equal to 1",
			)],
		));
	}
	let org = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = scope::resolve_mailbox_scope(&state.db, org, ctx.api_key_id.as_deref()).await?;
	scope::assert_thread_allowed(&state.db, &scope, org, &body.thread_id).await?;
	controllers::generate_reply(&state, org, &body).await
}
