//! `PATCH /v1/webhooks/{webhook_id}` (routes/webhooks/webhooks.routes.ts): proxied to the
//! webhook service.

use axum::{
	extract::{Path, State},
	http::{HeaderMap, Method},
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth};

use super::proxy::{self, Credentials, ProxyRequest, RawBody};
use crate::state::AppState;

/// Update webhook
///
/// Updates a webhook by its ID. Requires a logged-in user (session or API key) with access to the webhook's organization.
#[utoipa::path(
	patch,
	path = "/v1/webhooks/{webhook_id}",
	tag = "Webhooks",
	operation_id = "patchApiInboxV1WebhooksByWebhook_id",
	params(
		("webhook_id" = String, Path, description = "Webhook ID", min_length = 1),
	),
	responses()
)]
pub async fn update_webhook(
	Auth(_ctx): Auth,
	State(state): State<AppState>,
	Path(webhook_id): Path<String>,
	headers: HeaderMap,
	RawBody(bytes): RawBody,
) -> ApiResult<Response> {
	let body = proxy::parse_body(&headers, &bytes)?;
	let value = proxy::proxy_to_webhook_service(
		&state,
		ProxyRequest {
			method: Method::PATCH,
			path: format!("/v1/{}", proxy::path_segment(&webhook_id)),
			query: None,
			body,
			credentials: Credentials::from_headers(&headers),
		},
	)
	.await?;
	Ok(proxy::into_response(value))
}
