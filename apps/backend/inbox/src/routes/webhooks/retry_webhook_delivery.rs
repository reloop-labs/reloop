//! `POST /v1/webhooks/deliveries/{delivery_id}/retry` (routes/webhooks/webhooks.routes.ts): proxied to the
//! webhook service.

use axum::{
	extract::{Path, State},
	http::{HeaderMap, Method},
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth};

use super::proxy::{self, Credentials, ProxyRequest};
use crate::state::AppState;

/// Retry webhook delivery
///
/// Manually re-enqueues a specific webhook delivery attempt. Requires a logged-in user (session or API key) with access to the delivery's organization.
#[utoipa::path(
	post,
	path = "/v1/webhooks/deliveries/{delivery_id}/retry",
	tag = "Webhooks",
	operation_id = "postApiInboxV1WebhooksDeliveriesByDelivery_idRetry",
	params(
		("delivery_id" = String, Path, description = "Webhook Delivery ID", min_length = 1),
	),
	responses()
)]
pub async fn retry_webhook_delivery(
	Auth(_ctx): Auth,
	State(state): State<AppState>,
	Path(delivery_id): Path<String>,
	headers: HeaderMap,
) -> ApiResult<Response> {
	let value = proxy::proxy_to_webhook_service(
		&state,
		ProxyRequest {
			method: Method::POST,
			path: format!("/deliveries/{}/retry", proxy::path_segment(&delivery_id)),
			query: None,
			body: None,
			credentials: Credentials::from_headers(&headers),
		},
	)
	.await?;
	Ok(proxy::into_response(value))
}
