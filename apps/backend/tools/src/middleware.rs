//! Tools-specific HTTP layers: open CORS, the User-Agent rule with the
//! tools' exemptions, and the inject guard (internal-caller check, size cap,
//! per-IP limit). The shared layers (secure headers, global rate limit,
//! request log) come from `reloop_service`; see `app::build`.

use axum::{
	body::{Body, to_bytes},
	extract::{Request, State},
	http::{HeaderMap, HeaderValue, Method, StatusCode, header},
	middleware::Next,
	response::{IntoResponse, Response},
};
use reloop_service::ApiError;
use subtle::ConstantTimeEq;

use crate::{
	config::limits::{MAX_INJECT_BYTES, MAX_INTERNAL_INJECT_BYTES},
	errors,
	limits::{self, INJECT},
	state::AppState,
};

// ---------------------------------------------------------------- CORS --

/// Response headers a browser page may read (the limiter's, for back-off).
const EXPOSE_HEADERS: &str = "ratelimit-limit, ratelimit-remaining, ratelimit-reset, retry-after";

/// Request headers a preflight may ask for. Fixed, not reflected.
const ALLOW_HEADERS: &str = "content-type, accept, authorization, x-requested-with, user-agent";

/// Open CORS (`origin: true, credentials: false`, GET/POST/OPTIONS). Safe
/// here and nowhere else in the platform: no route takes credentials or
/// returns anything caller-specific, so `*` gives a page nothing a plain
/// `curl` wouldn't. Preflights are answered here, before routing, limits
/// and the User-Agent rule. Install outside the rate limiter so 429s carry
/// the header too (browsers hide responses without it).
pub async fn cors(request: Request, next: Next) -> Response {
	let preflight = request.method() == Method::OPTIONS
		&& request
			.headers()
			.contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
	if preflight {
		let mut response = StatusCode::NO_CONTENT.into_response();
		let headers = response.headers_mut();
		headers.insert(
			header::ACCESS_CONTROL_ALLOW_ORIGIN,
			HeaderValue::from_static("*"),
		);
		headers.insert(
			header::ACCESS_CONTROL_ALLOW_METHODS,
			HeaderValue::from_static("GET, POST, OPTIONS"),
		);
		headers.insert(
			header::ACCESS_CONTROL_ALLOW_HEADERS,
			HeaderValue::from_static(ALLOW_HEADERS),
		);
		headers.insert(
			header::ACCESS_CONTROL_MAX_AGE,
			HeaderValue::from_static("600"),
		);
		return response;
	}
	let mut response = next.run(request).await;
	let headers = response.headers_mut();
	headers.insert(
		header::ACCESS_CONTROL_ALLOW_ORIGIN,
		HeaderValue::from_static("*"),
	);
	headers.insert(
		header::ACCESS_CONTROL_EXPOSE_HEADERS,
		HeaderValue::from_static(EXPOSE_HEADERS),
	);
	response
}

// --------------------------------------------------------- Request log --

/// The path with bearer-like tokens replaced: a deliverability session or a
/// batch job token is the only thing guarding its report / addresses, so it
/// must never reach the logs. Query strings are never logged (they carry
/// addresses on GET).
pub fn loggable_path(path: &str) -> String {
	for marker in ["/v1/deliverability-test/", "/v1/email-health-check/batch/"] {
		if let Some(at) = path.find(marker) {
			let rest = &path[at + marker.len()..];
			if !rest.is_empty() && rest.trim_end_matches('/') != "inject" {
				return format!("{}{marker}:token", &path[..at]);
			}
		}
	}
	path.to_string()
}

/// One log event per request, like `reloop_service`'s request log but with
/// [`loggable_path`]. No IPs, no query strings, no bodies.
pub async fn request_log(request: Request, next: Next) -> Response {
	let method = request.method().clone();
	let path = request.uri().path().to_string();
	let started = std::time::Instant::now();
	let response = next.run(request).await;
	let trimmed = path.trim_end_matches('/');
	if trimmed.is_empty() || trimmed == "/api/tools" || trimmed.ends_with("/health") {
		return response;
	}
	let path = loggable_path(&path);
	let status = response.status().as_u16();
	let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
	if status >= 500 {
		tracing::error!(method = %method, path, status, duration_ms, "request");
	} else if status >= 400 {
		tracing::warn!(method = %method, path, status, duration_ms, "request");
	} else {
		tracing::info!(method = %method, path, status, duration_ms, "request");
	}
	response
}

// ---------------------------------------------------------- User-Agent --

/// Paths (suffixes, after `/api/tools`) that may omit the User-Agent:
/// infrastructure, plus the tools built to be called from other people's
/// code (undici and Bun send none by default). Same list as `index.ts`.
const UA_EXEMPT_SUFFIXES: &[&str] = &[
	"/health",
	"/openapi",
	"/openapi/json",
	"/swagger",
	"/agent-card.json",
	"/v1/temp-email-checker",
	"/v1/spam-check",
	"/v1/blocklist-check",
	"/v1/deliverability-test",
	"/v1/deliverability-test/inject",
	"/v1/email-health-check",
	"/v1/email-health-check/batch",
	"/v1/bimi-check",
];

fn ua_exempt(path: &str) -> bool {
	let path = path.trim_end_matches('/');
	path.is_empty() || UA_EXEMPT_SUFFIXES.iter().any(|s| path.ends_with(s))
}

/// `requireUserAgentPlugin` with the tools' exemptions. Install as a route
/// layer so unmatched paths still get the normal 404.
pub async fn require_user_agent(request: Request, next: Next) -> Response {
	let has_ua = request
		.headers()
		.get(header::USER_AGENT)
		.and_then(|v| v.to_str().ok())
		.is_some_and(|ua| !ua.trim().is_empty());
	if has_ua || ua_exempt(request.uri().path()) {
		return next.run(request).await;
	}
	ApiError::new(400, "User-Agent header is required")
		.why("All API requests must include a non-empty User-Agent header so traffic can be attributed and abuse can be reduced.")
		.fix("Send a User-Agent header identifying your client, e.g. MyApp/1.0 or the official Reloop SDK user agent.")
		.into_response()
}

// -------------------------------------------------------------- Inject --

/// True when the caller holds `RELOOP_INTERNAL_SECRET` (`x-internal-secret`),
/// compared in constant time. Always false when no usable secret is set.
pub fn is_internal_caller(headers: &HeaderMap, secret: Option<&str>) -> bool {
	let Some(expected) = secret.filter(|s| !s.is_empty()) else {
		return false;
	};
	headers
		.get("x-internal-secret")
		.is_some_and(|given| given.as_bytes().ct_eq(expected.as_bytes()).into())
}

/// Whether the inject handler's caller is a trusted Reloop service. Set by
/// [`inject_guard`] as a request extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InternalCaller(pub bool);

/// Route layer for `POST /v1/deliverability-test/inject`:
/// - internal callers: body up to 10 MB, no per-IP limit;
/// - anonymous callers: 413 above 1 MB (by `content-length` before reading,
///   then by the bytes actually read, so chunked bodies can't slip past),
///   then the [`INJECT`] tier (20/min per IP).
///
/// The body is buffered here (bounded), so the handler's `Json` extractor
/// never sees more than the cap. The handler reads [`InternalCaller`].
pub async fn inject_guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
	let internal = is_internal_caller(request.headers(), state.config.internal_secret.as_deref());
	let max = if internal {
		MAX_INTERNAL_INJECT_BYTES
	} else {
		MAX_INJECT_BYTES
	};
	// JSON wrapping and escaping add a little; TS allowed max + 1 KB.
	let cap = max + 1024;
	let declared = request
		.headers()
		.get(header::CONTENT_LENGTH)
		.and_then(|v| v.to_str().ok())
		.and_then(|v| v.parse::<u64>().ok());
	if declared.is_some_and(|len| len > cap as u64) {
		return errors::message_too_large(max).into_response();
	}

	let mut outcome = None;
	if !internal {
		let result = limits::consume(&state.redis, &INJECT, limits::request_ip(&request)).await;
		if result.limited {
			let mut response = limits::limited_error(&INJECT, &result, "messages").into_response();
			limits::apply_headers(&mut response, &INJECT, &result);
			return response;
		}
		outcome = Some(result);
	}

	let (mut parts, body) = request.into_parts();
	let Ok(bytes) = to_bytes(body, cap).await else {
		return errors::message_too_large(max).into_response();
	};
	parts.extensions.insert(InternalCaller(internal));
	let mut response = next
		.run(Request::from_parts(parts, Body::from(bytes)))
		.await;
	if let Some(outcome) = outcome {
		limits::apply_headers(&mut response, &INJECT, &outcome);
	}
	response
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ua_exemptions_match_index_ts() {
		assert!(ua_exempt("/api/tools/health"));
		assert!(ua_exempt("/api/tools/v1/spam-check"));
		assert!(ua_exempt("/api/tools/v1/spam-check/"));
		assert!(ua_exempt("/api/tools/v1/deliverability-test/inject"));
		assert!(!ua_exempt("/api/tools/v1/spam-check/rewrite"));
		assert!(!ua_exempt("/api/tools/v1/check"));
		assert!(!ua_exempt("/api/tools/v1/auth-checker"));
		assert!(!ua_exempt("/api/tools/v1/deliverability-test/abc"));
	}

	#[test]
	fn tokens_never_reach_the_log() {
		assert_eq!(
			loggable_path("/api/tools/v1/deliverability-test/test-0123abcd"),
			"/api/tools/v1/deliverability-test/:token"
		);
		assert_eq!(
			loggable_path("/api/tools/v1/email-health-check/batch/deadbeef/"),
			"/api/tools/v1/email-health-check/batch/:token"
		);
		assert_eq!(
			loggable_path("/api/tools/v1/deliverability-test/inject"),
			"/api/tools/v1/deliverability-test/inject"
		);
		assert_eq!(
			loggable_path("/api/tools/v1/email-health-check/batch"),
			"/api/tools/v1/email-health-check/batch"
		);
	}

	#[test]
	fn internal_caller_needs_the_exact_secret() {
		let mut headers = HeaderMap::new();
		assert!(!is_internal_caller(&headers, Some("s3cret")));
		headers.insert("x-internal-secret", HeaderValue::from_static("s3cret"));
		assert!(is_internal_caller(&headers, Some("s3cret")));
		assert!(!is_internal_caller(&headers, Some("s3cret2")));
		assert!(!is_internal_caller(&headers, None));
		assert!(!is_internal_caller(&headers, Some("")));
	}
}
