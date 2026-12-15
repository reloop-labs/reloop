//! CSRF defence and credentialed CORS for the cookie-authenticated API
//! (`middleware/origin-guard.ts` and the TS service's `cors(...)` plugin).
//! Both are layered over the whole route table in `main.rs`, so a forged
//! request never reaches an extractor or handler.

use std::sync::Arc;

use axum::{
	body::Body,
	extract::{OriginalUri, Request, State},
	http::{HeaderMap, HeaderValue, Method, StatusCode, header},
	middleware::Next,
	response::{IntoResponse, Response},
};
use reloop_service::ApiError;

use crate::{
	config::PROTECTED_PATH_PREFIX,
	request_origin::{AllowedOrigins, check_request_origin, is_trusted_origin},
};

/// How long a browser may cache a preflight answer (Elysia cors' `maxAge`).
const PREFLIGHT_MAX_AGE_SECONDS: &str = "5";

/// The path as the client sent it (axum's `nest` strips the prefix from
/// `uri()` but keeps the original in `OriginalUri`).
fn request_path(request: &Request) -> &str {
	request
		.extensions()
		.get::<OriginalUri>()
		.map_or_else(|| request.uri().path(), |original| original.0.path())
}

pub fn is_protected_path(path: &str) -> bool {
	path.starts_with(PROTECTED_PATH_PREFIX)
}

/// 403 for a cross-site state-changing request to `/api/admin/v1/*`.
pub fn cross_site_blocked(why: String) -> ApiError {
	ApiError::new(403, "Cross-site request blocked")
		.why(why)
		.fix("Call the admin API from the Reloop console or dashboard")
}

/// Rejects state-changing requests to the admin and support API unless they
/// come from an allowed origin (see `request_origin.rs`). Public routes
/// (`/`, `/health`, `POST /startup-applications`) are left alone.
pub async fn origin_guard(
	State(allowed): State<Arc<AllowedOrigins>>,
	request: Request,
	next: Next,
) -> Response {
	if is_protected_path(request_path(&request))
		&& let Err(why) = check_request_origin(request.method(), request.headers(), &allowed)
	{
		return cross_site_blocked(why).into_response();
	}
	next.run(request).await
}

fn origin_header(headers: &HeaderMap) -> Option<&str> {
	headers
		.get(header::ORIGIN)
		.and_then(|value| value.to_str().ok())
}

/// The `Access-Control-Allow-Origin` value for a trusted origin. Never `*`
/// and never an arbitrary reflected origin: credentials are allowed.
fn allowed_origin(headers: &HeaderMap, allowed: &AllowedOrigins) -> Option<HeaderValue> {
	let origin = origin_header(headers)?;
	let host = headers
		.get(header::HOST)
		.and_then(|value| value.to_str().ok());
	if !is_trusted_origin(Some(origin), host, allowed) {
		return None;
	}
	HeaderValue::from_str(origin).ok()
}

fn add_cors_headers(target: &mut HeaderMap, allow_origin: Option<HeaderValue>) {
	target.append(header::VARY, HeaderValue::from_static("Origin"));
	if let Some(origin) = allow_origin {
		target.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
		target.insert(
			header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
			HeaderValue::from_static("true"),
		);
	}
}

/// Credentialed CORS for our own front ends only. Every `OPTIONS` is
/// answered as a preflight (204), as Elysia's cors plugin did; other
/// responses get the allow-origin headers when the origin is trusted.
///
/// Unlike the TS plugin, `Access-Control-Expose-Headers` is not set to the
/// request's header names, and an untrusted origin gets no
/// `Access-Control-Allow-Credentials`.
pub async fn cors(
	State(allowed): State<Arc<AllowedOrigins>>,
	request: Request,
	next: Next,
) -> Response {
	let allow_origin = allowed_origin(request.headers(), &allowed);
	if request.method() == Method::OPTIONS {
		let mut response = Response::new(Body::empty());
		*response.status_mut() = StatusCode::NO_CONTENT;
		let headers = response.headers_mut();
		if let Some(method) = request
			.headers()
			.get(header::ACCESS_CONTROL_REQUEST_METHOD)
			.cloned()
		{
			headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, method);
		}
		if let Some(requested) = request
			.headers()
			.get(header::ACCESS_CONTROL_REQUEST_HEADERS)
			.cloned()
		{
			headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, requested);
		}
		headers.insert(
			header::ACCESS_CONTROL_MAX_AGE,
			HeaderValue::from_static(PREFLIGHT_MAX_AGE_SECONDS),
		);
		add_cors_headers(headers, allow_origin);
		return response;
	}
	let mut response = next.run(request).await;
	add_cors_headers(response.headers_mut(), allow_origin);
	response
}

#[cfg(test)]
mod tests {
	use axum::{
		Router,
		middleware::from_fn_with_state,
		routing::{get, post},
	};
	use tower::ServiceExt;

	use super::*;
	use crate::request_origin::tests::allowed;

	fn app() -> Router {
		let allowed = Arc::new(allowed());
		let inner = Router::new()
			.route("/v1/suppressions/c1/remove", post(|| async { "ok" }))
			.route("/v1/overview", get(|| async { "ok" }))
			.route("/startup-applications", post(|| async { "ok" }))
			.layer(from_fn_with_state(allowed.clone(), origin_guard))
			.layer(from_fn_with_state(allowed, cors));
		Router::new().nest("/api/admin", inner)
	}

	async fn call(path: &str, method: Method, pairs: &[(&'static str, &str)]) -> Response {
		let mut request = Request::builder()
			.method(method)
			.uri(format!("/api/admin{path}"))
			.header("host", "reloop.sh");
		for (name, value) in pairs {
			request = request.header(*name, *value);
		}
		app()
			.oneshot(request.body(Body::empty()).unwrap())
			.await
			.unwrap()
	}

	async fn json(response: Response) -> serde_json::Value {
		let body = axum::body::to_bytes(response.into_body(), usize::MAX)
			.await
			.unwrap();
		serde_json::from_slice(&body).unwrap()
	}

	#[tokio::test]
	async fn rejects_a_forged_admin_post() {
		let response = call(
			"/v1/suppressions/c1/remove",
			Method::POST,
			&[
				("origin", "https://evil.reloop.sh"),
				("sec-fetch-site", "same-site"),
			],
		)
		.await;
		assert_eq!(response.status(), 403);
		assert!(
			response
				.headers()
				.get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
				.is_none()
		);
		let body = json(response).await;
		assert_eq!(body["message"], "Cross-site request blocked");
		assert!(body["why"].as_str().unwrap().contains("evil.reloop.sh"));
		assert_eq!(
			body["fix"],
			"Call the admin API from the Reloop console or dashboard"
		);
	}

	#[tokio::test]
	async fn passes_the_console_post_and_any_get() {
		let post = call(
			"/v1/suppressions/c1/remove",
			Method::POST,
			&[("origin", "https://console.reloop.sh")],
		)
		.await;
		assert_eq!(post.status(), 200);
		assert_eq!(
			post.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
			"https://console.reloop.sh"
		);
		assert_eq!(
			post.headers()[header::ACCESS_CONTROL_ALLOW_CREDENTIALS],
			"true"
		);
		let get = call(
			"/v1/overview",
			Method::GET,
			&[("origin", "https://evil.example")],
		)
		.await;
		assert_eq!(get.status(), 200);
		assert!(
			get.headers()
				.get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
				.is_none()
		);
	}

	#[tokio::test]
	async fn leaves_public_routes_alone() {
		let response = call(
			"/startup-applications",
			Method::POST,
			&[("origin", "https://evil.example")],
		)
		.await;
		assert_eq!(response.status(), 200);
	}

	#[tokio::test]
	async fn answers_preflights() {
		let response = call(
			"/v1/suppressions/c1/remove",
			Method::OPTIONS,
			&[
				("origin", "https://console.reloop.sh"),
				("access-control-request-method", "POST"),
				("access-control-request-headers", "content-type"),
			],
		)
		.await;
		assert_eq!(response.status(), 204);
		let headers = response.headers();
		assert_eq!(
			headers[header::ACCESS_CONTROL_ALLOW_ORIGIN],
			"https://console.reloop.sh"
		);
		assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_METHODS], "POST");
		assert_eq!(
			headers[header::ACCESS_CONTROL_ALLOW_HEADERS],
			"content-type"
		);
		assert_eq!(headers[header::ACCESS_CONTROL_MAX_AGE], "5");

		let foreign = call(
			"/v1/overview",
			Method::OPTIONS,
			&[("origin", "https://evil.example")],
		)
		.await;
		assert_eq!(foreign.status(), 204);
		assert!(
			foreign
				.headers()
				.get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
				.is_none()
		);
	}
}
