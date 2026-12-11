//! `POST /deliveries/{delivery_id}/retry` (not under `/v1`): manual replay.
//!
//! Inserts a *new* pending delivery (`replay_of_delivery_id` = the original)
//! and asks workflow, which owns the delivery queue, to queue it by
//! publishing `webhook.delivery.enqueue` `{deliveryId, attempts}` with
//! `Nats-Msg-Id = deliveryId` (JetStream dedup). If the publish fails the row
//! stays pending and workflow's sweeper queues it within minutes, so the
//! replay is still accepted.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::{ApiError, ApiResult, auth::Auth, bus::events};
use reloop_webhook_delivery::retry::resolve_webhook_max_attempts;
use serde::Serialize;

use super::Call;
use crate::{
	audit::RequestInfo, db, errors, models::RetryDeliveryResponse, state::AppState, validate,
};

/// The `webhook.delivery.enqueue` payload (`webhook-delivery-enqueue.ts`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueueMessage<'a> {
	pub delivery_id: &'a str,
	pub attempts: u32,
}

/// Retry webhook delivery
///
/// Manually re-enqueues a specific webhook delivery attempt. Only organization owners and admins, or API keys without address restrictions, may call it.
#[utoipa::path(
	post,
	path = "/deliveries/{delivery_id}/retry",
	tag = "Webhooks",
	operation_id = "postApiWebhookDeliveriesByDelivery_idRetry",
	params(("delivery_id" = String, Path, description = "Webhook Delivery ID")),
	responses(
		(status = 200, body = RetryDeliveryResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn retry_delivery(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(delivery_id): Path<String>,
	request: RequestInfo,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result: ApiResult<RetryDeliveryResponse> = async {
		validate::path_id("delivery_id", &delivery_id)?;
		// Re-sends a signed event with a fresh timestamp (a replay).
		call.require_privileged("replay webhook deliveries").await?;

		let source = db::replay_source(&state.db, &delivery_id, call.organization_id())
			.await
			.map_err(ApiError::internal)?
			// A soft-deleted webhook must not keep receiving replays.
			.filter(|source| !source.webhook_deleted)
			.ok_or_else(|| errors::delivery_not_found(&delivery_id))?;
		if matches!(
			source.webhook_status.as_str(),
			"disabled" | "failed" | "paused"
		) {
			return Err(errors::webhook_not_active(&source.webhook_status));
		}

		let new_delivery_id = format!("whde_{}", cuid2::create_id());
		let max_attempts =
			resolve_webhook_max_attempts(Some(f64::from(source.webhook_max_retries)));
		db::insert_replay(&state.db, &new_delivery_id, &source, max_attempts as i32)
			.await
			.map_err(ApiError::internal)?;

		let message = EnqueueMessage {
			delivery_id: &new_delivery_id,
			attempts: max_attempts,
		};
		if let Err(error) = state
			.bus
			.publish_with_msg_id(events::WEBHOOK_DELIVERY_ENQUEUE, &message, &new_delivery_id)
			.await
		{
			tracing::warn!(
				delivery_id = %new_delivery_id,
				error = %format!("{error:#}"),
				"Couldn't publish webhook.delivery.enqueue; sweeper will queue it"
			);
		}

		Ok(RetryDeliveryResponse {
			success: true,
			message: "Webhook delivery replay initiated".into(),
			new_delivery_id,
		})
	}
	.await;
	call.respond_audited(StatusCode::OK, "delivery_replayed", result)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn enqueue_payload_matches_the_workflow_contract() {
		let json = serde_json::to_string(&EnqueueMessage {
			delivery_id: "whde_abc",
			attempts: 7,
		})
		.unwrap();
		assert_eq!(json, r#"{"deliveryId":"whde_abc","attempts":7}"#);
	}
}
