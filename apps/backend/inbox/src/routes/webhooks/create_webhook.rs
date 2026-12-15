//! `POST /v1/webhooks/` (routes/webhooks/webhooks.routes.ts): proxied to the
//! webhook service.

use axum::{
	extract::State,
	http::{HeaderMap, Method},
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth};

use super::proxy::{self, Credentials, ProxyRequest, RawBody};
use crate::state::AppState;

/// Create webhook
///
/// Creates a webhook for the active organization. Requires a logged-in user (session or API key).
#[utoipa::path(
	post,
	path = "/v1/webhooks/",
	tag = "Webhooks",
	operation_id = "postApiInboxV1Webhooks",
	responses()
)]
pub async fn create_webhook(
	Auth(_ctx): Auth,
	State(state): State<AppState>,
	headers: HeaderMap,
	RawBody(bytes): RawBody,
) -> ApiResult<Response> {
	let body = proxy::parse_body(&headers, &bytes)?;
	let value = proxy::proxy_to_webhook_service(
		&state,
		ProxyRequest {
			method: Method::POST,
			path: "/v1".to_string(),
			query: None,
			body,
			credentials: Credentials::from_headers(&headers),
		},
	)
	.await?;
	Ok(proxy::into_response(value))
}
