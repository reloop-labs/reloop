use axum::{Json, body::Bytes, extract::State};
use reloop_service::{ApiResult, auth::Auth};

use super::{
	body, load_and_sign,
	models::{self, SignTestEventBody, SignTestEventResponse},
	organization_of,
};
use crate::{privileged::require_privileged, state::AppState};

/// Sign test webhook event
///
/// Generates signed headers and body for sending a test webhook directly from the client without storing event actions or delivery records. The body carries `"test": true` and a `Reloop-Test: true` header. Only organization owners and admins, or API keys without address restrictions, may call it.
#[utoipa::path(
	post,
	path = "/v1/sign-test-event",
	operation_id = "postApiWebhookV1Sign-test-event",
	tag = "Webhooks",
	request_body = SignTestEventBody,
	responses(
		(status = 200, body = SignTestEventResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn sign_test_event(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	raw: Bytes,
) -> ApiResult<Json<SignTestEventResponse>> {
	let organization_id = organization_of(&ctx)?;
	// Body first, as Elysia validated it before the handler ran.
	let input: SignTestEventBody = body::parse(&raw)?;
	models::check(&input.webhook_id, &input.event, &input.payload)?;
	require_privileged(&ctx, &state.db, "sign test events").await?;
	let signed = load_and_sign(
		&state,
		organization_id,
		&input.webhook_id,
		&input.event,
		input.payload,
	)
	.await?;
	Ok(Json(signed.into()))
}
