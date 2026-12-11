//! `POST /v1/trigger`: publish `webhook.triggered` so workflow's dispatcher
//! fans the event out to every subscribed endpoint, signed as genuine.
//! Privileged callers only.

use axum::{body::Bytes, extract::State, http::StatusCode, response::Response};
use reloop_service::{ApiResult, auth::Auth, bus::events};
use serde::Serialize;
use serde_json::{Map, Value};

use super::Call;
use crate::{audit::RequestInfo, models::TriggerWebhookResponse, state::AppState, validate};

/// The `webhook.triggered` payload the dispatcher reads.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Triggered<'a> {
	event: &'a str,
	payload: &'a Map<String, Value>,
	organization_id: &'a str,
	user_id: &'a str,
}

/// Trigger webhooks
///
/// Triggers webhooks subscribed to a specific event. Only organization owners and admins, or API keys without address restrictions, may call it.
#[utoipa::path(
	post,
	path = "/v1/trigger",
	tag = "Webhooks",
	operation_id = "postApiWebhookV1Trigger",
	request_body = crate::models::TriggerWebhookBody,
	responses(
		(status = 200, body = TriggerWebhookResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn trigger_webhook(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result: ApiResult<TriggerWebhookResponse> = async {
		let body = call.json_body(&body)?;
		let input = validate::trigger_body(body.as_ref())?;
		call.require_privileged("trigger webhook events").await?;
		let organization_id = call.organization_id();
		tracing::info!(event = %input.event, organization_id, "Triggering webhook event publication");
		let message = Triggered {
			event: &input.event,
			payload: &input.payload,
			organization_id,
			user_id: &ctx.user_id,
		};
		Ok(
			match state.bus.publish(events::WEBHOOK_TRIGGERED, &message).await {
				Ok(()) => TriggerWebhookResponse {
					success: true,
					message: "Webhook event published successfully".into(),
				},
				// Like TS: 200 with success false. The NATS error text stays in
				// the log instead of the response.
				Err(error) => {
					tracing::error!(error = %format!("{error:#}"), "Failed to trigger webhook event");
					TriggerWebhookResponse {
						success: false,
						message: "Failed to trigger webhook event".into(),
					}
				}
			},
		)
	}
	.await;
	call.respond_audited(StatusCode::OK, "triggered", result)
}
