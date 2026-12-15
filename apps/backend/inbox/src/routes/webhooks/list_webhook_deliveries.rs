//! `GET /v1/webhooks/{webhook_id}/deliveries` (routes/webhooks/webhooks.routes.ts): proxied to the
//! webhook service.

use axum::{
	extract::{Path, RawQuery, State},
	http::{HeaderMap, Method},
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth};

use super::proxy::{self, Credentials, ProxyRequest};
use crate::state::AppState;

/// List webhook deliveries
///
/// Fetches a paginated list of delivery attempts for a specific webhook. Requires a logged-in user (session or API key) with access to the webhook's organization.
#[utoipa::path(
	get,
	path = "/v1/webhooks/{webhook_id}/deliveries",
	tag = "Webhooks",
	operation_id = "getApiInboxV1WebhooksByWebhook_idDeliveries",
	params(
		("webhook_id" = String, Path, description = "Webhook ID", min_length = 1),
	),
	responses()
)]
pub async fn list_webhook_deliveries(
	Auth(_ctx): Auth,
	State(state): State<AppState>,
	Path(webhook_id): Path<String>,
	RawQuery(query): RawQuery,
	headers: HeaderMap,
) -> ApiResult<Response> {
	let value = proxy::proxy_to_webhook_service(
		&state,
		ProxyRequest {
			method: Method::GET,
			path: format!("/v1/{}/deliveries", proxy::path_segment(&webhook_id)),
			query: proxy::search(query.as_deref()),
			body: None,
			credentials: Credentials::from_headers(&headers),
		},
	)
	.await?;
	Ok(proxy::into_response(value))
}
