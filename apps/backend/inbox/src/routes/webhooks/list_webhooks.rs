//! `GET /v1/webhooks/` (routes/webhooks/webhooks.routes.ts): proxied to the
//! webhook service.

use axum::{
	extract::{RawQuery, State},
	http::{HeaderMap, Method},
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth};

use super::proxy::{self, Credentials, ProxyRequest};
use crate::state::AppState;

/// List webhooks
///
/// Lists webhooks for the active organization. Requires a logged-in user (session or API key).
#[utoipa::path(
	get,
	path = "/v1/webhooks/",
	tag = "Webhooks",
	operation_id = "getApiInboxV1Webhooks",
	responses()
)]
pub async fn list_webhooks(
	Auth(_ctx): Auth,
	State(state): State<AppState>,
	RawQuery(query): RawQuery,
	headers: HeaderMap,
) -> ApiResult<Response> {
	let value = proxy::proxy_to_webhook_service(
		&state,
		ProxyRequest {
			method: Method::GET,
			path: "/v1".to_string(),
			query: proxy::search(query.as_deref()),
			body: None,
			credentials: Credentials::from_headers(&headers),
		},
	)
	.await?;
	Ok(proxy::into_response(value))
}
