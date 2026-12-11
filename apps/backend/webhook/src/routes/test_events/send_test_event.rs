use axum::{Json, body::Bytes, extract::State};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{
	body,
	deliver::{deliver_to_endpoint, deliver_to_listener},
	load_and_sign,
	models::{self, SendTestEventBody, SendTestEventResponse, TestTarget},
	organization_of,
};
use crate::{
	errors,
	listen::{
		ListenEventMessage, is_valid_session_id, new_delivery_id, relay_unavailable,
		store::ListenStore,
	},
	privileged::require_privileged,
	state::AppState,
};

/// Shown as the target URL when the session did not say where it forwards.
const LISTENER_FALLBACK_URL: &str = "reloop webhooks listen";

/// Send test webhook event
///
/// Signs a test event and delivers it from Reloop's servers to the webhook URL, or to a `reloop webhooks listen` session. Returns the status code, timing and a short reason; the endpoint's response body is not returned. The body carries `"test": true` and a `Reloop-Test: true` header. Only organization owners and admins, or API keys without address restrictions, may call it. No event actions or delivery records are stored.
#[utoipa::path(
	post,
	path = "/v1/send-test-event",
	operation_id = "postApiWebhookV1Send-test-event",
	tag = "Webhooks",
	request_body = SendTestEventBody,
	responses(
		(status = 200, body = SendTestEventResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
		(status = 503, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn send_test_event(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	raw: Bytes,
) -> ApiResult<Json<SendTestEventResponse>> {
	let organization_id = organization_of(&ctx)?;
	let input: SendTestEventBody = body::parse(&raw)?;
	models::check(&input.webhook_id, &input.event, &input.payload)?;
	require_privileged(&ctx, &state.db, "send signed test events").await?;
	let listener = input.listener().map(str::to_string);
	let signed = load_and_sign(
		&state,
		organization_id,
		&input.webhook_id,
		&input.event,
		input.payload,
	)
	.await?;

	let Some(session_id) = listener else {
		let development = state.config.node_env == "development";
		let delivery = deliver_to_endpoint(state.http, &signed, development).await;
		let url = signed.url.clone();
		return Ok(Json(SendTestEventResponse::new(
			TestTarget::Endpoint,
			url,
			signed,
			delivery,
		)));
	};

	// An id that is not ours cannot name an online session; refusing it here
	// keeps it out of Redis keys and NATS subjects.
	let offline = || errors::listener_offline(&errors::truncate(&session_id, 100));
	if !is_valid_session_id(&session_id) {
		return Err(offline());
	}
	let session = ListenStore::new(state.redis.clone())
		.get(&session_id, organization_id)
		.await
		.map_err(|e| ApiError::internal(format!("{e:#}")))?
		.ok_or_else(offline)?;
	let message = ListenEventMessage {
		delivery_id: new_delivery_id(),
		event_id: signed.event_id().to_string(),
		event_type: input.event,
		headers: signed.headers.clone(),
		raw_body: signed.raw_body.clone(),
	};
	let delivery = deliver_to_listener(&state.bus, &session_id, &message)
		.await
		.map_err(relay_unavailable)?;
	let url = session
		.forward_to
		.unwrap_or_else(|| LISTENER_FALLBACK_URL.to_string());
	Ok(Json(SendTestEventResponse::new(
		TestTarget::Listener,
		url,
		signed,
		delivery,
	)))
}
