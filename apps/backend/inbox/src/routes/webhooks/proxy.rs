//! `webhooks.proxy.ts`: forwards an authenticated request to the webhook
//! service with the caller's own credentials.
//!
//! Security: callers have already passed `Auth`, so a logged-in user
//! (session or API key) is guaranteed. The user's own `x-api-key` / cookie
//! is forwarded; there is no internal-secret fallback, because the webhook
//! service's `auth` macro is session-or-API-key only and scopes the
//! organization on the forwarded credential.

use axum::{
	Json,
	body::Bytes,
	http::{HeaderMap, HeaderValue, Method, header},
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, ApiResult};
use serde_json::Value;

use crate::{
	attachments::encode_uri_component,
	config::SERVICE_USER_AGENT,
	js::slice16_lossy,
	mail_send::{passthrough_status, readable_message, truthy_field},
	state::AppState,
};

/// `ProxyWebhookRequest`.
pub struct ProxyRequest {
	pub method: Method,
	pub path: String,
	/// `new URL(request.url).search`, appended after another `?` as TS did.
	pub query: Option<String>,
	pub body: Option<Value>,
	pub credentials: Credentials,
}

/// `credentials(request)`: the caller's `x-api-key` and `cookie` headers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Credentials {
	pub api_key: Option<String>,
	pub cookie: Option<String>,
}

impl Credentials {
	pub fn from_headers(headers: &HeaderMap) -> Self {
		let get = |name: &str| {
			headers
				.get(name)
				.map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
		};
		Self {
			api_key: get("x-api-key"),
			cookie: get("cookie"),
		}
	}
}

/// `new URL(request.url).search`: `?` plus the raw query, or empty.
pub fn search(query: Option<&str>) -> Option<String> {
	query.filter(|q| !q.is_empty()).map(|q| format!("?{q}"))
}

/// The webhook service URL. As in TS, `query` (already starting with `?`)
/// is appended after another `?`.
pub fn proxy_url(base_url: &str, path: &str, query: Option<&str>) -> String {
	let query = query
		.filter(|q| !q.is_empty())
		.map(|q| format!("?{q}"))
		.unwrap_or_default();
	format!("{base_url}/api/webhook{path}{query}")
}

pub fn authentication_required() -> ApiError {
	ApiError::new(401, "Authentication required")
		.why("A signed-in user session or API key is required to manage webhooks")
		.fix("Sign in or provide a valid x-api-key header")
}

pub fn invalid_response() -> ApiError {
	ApiError::new(502, "Invalid response from webhook service")
		.why("The webhook service returned malformed JSON")
		.fix("Retry the request")
}

/// The error for a non-2xx answer: the service's `why`, else its
/// `message` (`||`: any truthy value), else its body (500 characters), else
/// the status. As `apiErrorsPlugin` answered it: a status outside 400..599
/// becomes 500 and a JSON-looking message goes through `readableMessage`.
pub fn upstream_error(status: u16, text: &str) -> ApiError {
	let mut why = format!("Webhook service returned {status}");
	match serde_json::from_str::<Value>(text) {
		// `null.why` threw inside the try, like a parse error.
		Ok(Value::Null) | Err(_) => {
			if !text.is_empty() {
				why = slice16_lossy(text, 500);
			}
		}
		Ok(parsed) => {
			if let Some(found) =
				truthy_field(&parsed, "why").or_else(|| truthy_field(&parsed, "message"))
			{
				why = found;
			}
		}
	}
	ApiError::new(passthrough_status(status), readable_message(&why))
		.why(why)
		.fix("Check webhook service logs for details")
}

/// A path parameter as one URL segment (`encodeURIComponent`), so `/`, `?`
/// and `#` in an id cannot reach another path of the base URL. TS put the
/// raw value in the URL.
pub fn path_segment(value: &str) -> String {
	encode_uri_component(value)
}

/// `proxyToWebhookService`.
pub async fn proxy_to_webhook_service(state: &AppState, req: ProxyRequest) -> ApiResult<Value> {
	let api_key = req.credentials.api_key.filter(|k| !k.is_empty());
	let cookie = req.credentials.cookie.filter(|c| !c.is_empty());
	if api_key.is_none() && cookie.is_none() {
		return Err(authentication_required());
	}

	let url = proxy_url(&state.config.base_url, &req.path, req.query.as_deref());
	tracing::info!(
		"[INBOX] Proxying webhook management call to {} {url}",
		req.method
	);

	let mut request = state
		.http
		.request(req.method, &url)
		.header(header::CONTENT_TYPE, "application/json")
		// The webhook service requires a non-empty User-Agent.
		.header(header::USER_AGENT, SERVICE_USER_AGENT);
	if let Some(api_key) = api_key {
		request = request.header("x-api-key", api_key);
	}
	if let Some(cookie) = cookie {
		request = request.header(header::COOKIE, cookie);
	}
	if let Some(body) = &req.body {
		request = request.body(serde_json::to_vec(body).map_err(ApiError::internal)?);
	}

	let response = request.send().await.map_err(ApiError::internal)?;
	let status = response.status();
	let text = response.text().await.map_err(ApiError::internal)?;

	if !status.is_success() {
		tracing::error!("[INBOX] Webhook service error: {} {text}", status.as_u16());
		return Err(upstream_error(status.as_u16(), &text));
	}

	if text.is_empty() {
		return Ok(Value::Object(Default::default()));
	}
	serde_json::from_str(&text).map_err(|_| {
		tracing::error!(
			"[INBOX] Webhook service returned invalid JSON: {}",
			slice16_lossy(&text, 200)
		);
		invalid_response()
	})
}

/// What Elysia sent for a handler's return value: objects and arrays as
/// JSON, a string or number as plain text.
pub fn into_response(value: Value) -> Response {
	match value {
		Value::String(text) => text_response(text),
		Value::Number(n) => text_response(n.to_string()),
		Value::Bool(b) => text_response(b.to_string()),
		other => Json(other).into_response(),
	}
}

fn text_response(text: String) -> Response {
	let mut response = text.into_response();
	response.headers_mut().insert(
		header::CONTENT_TYPE,
		HeaderValue::from_static("text/plain; charset=utf-8"),
	);
	response
}

/// The raw request body (an extractor utoipa does not mistake for a
/// documented body: these routes had no body schema).
pub struct RawBody(pub Bytes);

impl<S: Send + Sync> axum::extract::FromRequest<S> for RawBody {
	type Rejection = ApiError;

	async fn from_request(request: axum::extract::Request, state: &S) -> Result<Self, ApiError> {
		Bytes::from_request(request, state)
			.await
			.map(Self)
			.map_err(|_| ApiError::malformed_body())
	}
}

/// The body Elysia parsed for a route without a body schema: JSON (400 when
/// malformed), text, or a URL-encoded form; nothing for an empty body or
/// another content type.
pub fn parse_body(headers: &HeaderMap, bytes: &Bytes) -> ApiResult<Option<Value>> {
	if bytes.is_empty() {
		return Ok(None);
	}
	let content_type = headers
		.get(header::CONTENT_TYPE)
		.and_then(|v| v.to_str().ok())
		.unwrap_or_default()
		.to_ascii_lowercase();
	let essence = content_type.split(';').next().unwrap_or_default().trim();
	if essence == "application/json" || essence.ends_with("+json") {
		return serde_json::from_slice(bytes)
			.map(Some)
			.map_err(|_| ApiError::malformed_body());
	}
	if essence.starts_with("text/") {
		return Ok(Some(Value::String(
			String::from_utf8_lossy(bytes).into_owned(),
		)));
	}
	if essence == "application/x-www-form-urlencoded" {
		let form: serde_json::Map<String, Value> = form_urlencoded::parse(bytes)
			.map(|(k, v)| (k.into_owned(), Value::String(v.into_owned())))
			.collect();
		return Ok(Some(Value::Object(form)));
	}
	Ok(None)
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn urls_keep_the_ts_double_question_mark() {
		assert_eq!(
			proxy_url("https://local.reloop.sh", "/v1", None),
			"https://local.reloop.sh/api/webhook/v1"
		);
		let query = search(Some("limit=10"));
		assert_eq!(query.as_deref(), Some("?limit=10"));
		assert_eq!(
			proxy_url("https://local.reloop.sh", "/v1", query.as_deref()),
			"https://local.reloop.sh/api/webhook/v1??limit=10"
		);
		assert_eq!(search(Some("")), None);
	}

	#[test]
	fn credentials_come_from_the_request() {
		let mut headers = HeaderMap::new();
		headers.insert("x-api-key", HeaderValue::from_static("rl_x"));
		assert_eq!(
			Credentials::from_headers(&headers),
			Credentials {
				api_key: Some("rl_x".into()),
				cookie: None
			}
		);
	}

	#[test]
	fn upstream_errors_carry_the_service_reason() {
		let error = upstream_error(
			404,
			r#"{"message":"Webhook not found","why":"No webhook wh_1"}"#,
		);
		assert_eq!(error.status, 404);
		assert_eq!(error.body.message, "No webhook wh_1");
		assert_eq!(error.body.why.as_deref(), Some("No webhook wh_1"));
		assert_eq!(
			error.body.fix.as_deref(),
			Some("Check webhook service logs for details")
		);
		assert_eq!(
			upstream_error(400, r#"{"message":"Bad"}"#).body.message,
			"Bad"
		);
		assert_eq!(
			upstream_error(503, "").body.message,
			"Webhook service returned 503"
		);
		assert_eq!(
			upstream_error(502, "upstream down").body.message,
			"upstream down"
		);
		assert_eq!(
			upstream_error(500, &"x".repeat(600)).body.message.len(),
			500
		);
	}

	#[test]
	fn upstream_errors_follow_the_api_errors_plugin() {
		let redirect = upstream_error(304, "");
		assert_eq!(redirect.status, 500);
		assert_eq!(redirect.body.message, "Webhook service returned 304");

		let json_why = upstream_error(400, r#"{"why":"{\"summary\":\"Bad url\"}"}"#);
		assert_eq!(json_why.status, 400);
		assert_eq!(json_why.body.message, "Bad url");
		assert_eq!(
			json_why.body.why.as_deref(),
			Some(r#"{"summary":"Bad url"}"#)
		);

		let opaque = upstream_error(400, r#"{"message":"{oops"}"#);
		assert_eq!(opaque.body.message, "Request failed");

		let null = upstream_error(502, "null");
		assert_eq!(null.body.message, "null");
		assert_eq!(null.body.why.as_deref(), Some("null"));
	}

	#[test]
	fn path_parameters_stay_one_segment() {
		assert_eq!(path_segment("wh_abc123"), "wh_abc123");
		assert_eq!(
			path_segment("../../domain/v1/dom_1?x=1#y"),
			"..%2F..%2Fdomain%2Fv1%2Fdom_1%3Fx%3D1%23y"
		);
		let url = reqwest::Url::parse(&proxy_url(
			"https://local.reloop.sh",
			&format!("/v1/{}", path_segment("../../domain/v1/dom_1")),
			None,
		))
		.unwrap();
		assert!(url.path().starts_with("/api/webhook/v1/"));
	}

	#[test]
	fn bodies_follow_the_content_type() {
		let json_headers = {
			let mut h = HeaderMap::new();
			h.insert(
				header::CONTENT_TYPE,
				HeaderValue::from_static("application/json"),
			);
			h
		};
		assert_eq!(
			parse_body(
				&json_headers,
				&Bytes::from_static(br#"{"url":"https://x"}"#)
			)
			.unwrap(),
			Some(json!({"url": "https://x"}))
		);
		assert_eq!(
			parse_body(&json_headers, &Bytes::from_static(b"{"))
				.unwrap_err()
				.status,
			400
		);
		assert_eq!(parse_body(&json_headers, &Bytes::new()).unwrap(), None);
	}
}
