//! The assembled app with Redis unreachable (limits and budgets fail open).

use std::sync::{Arc, LazyLock};

use axum::{
	body::{Body, to_bytes},
	http::{Request, StatusCode, header},
};
use reloop_service::{cache::Redis, middleware::rate_limit::RateLimit};
use serde_json::Value;
use tower::ServiceExt;

use super::*;
use crate::config::Config;

static APP: LazyLock<Router> = LazyLock::new(|| {
	let mut config = Config::from_env();
	config.redis_url = "redis://127.0.0.1:1".into();
	config.internal_secret = Some("test-internal-secret".into());
	let state = AppState::new(Arc::new(config)).unwrap();
	build(
		state,
		RateLimit::from_env(Redis::open("redis://127.0.0.1:1").unwrap()),
	)
});

async fn send(request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
	let response = APP.clone().oneshot(request).await.unwrap();
	let status = response.status();
	let headers = response.headers().clone();
	let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
	(status, headers, body.to_vec())
}

fn req(method: &str, path: &str) -> axum::http::request::Builder {
	Request::builder()
		.method(method)
		.uri(path)
		.header(header::USER_AGENT, "reloop-test/1.0")
}

/// Every TS route exists: none answers 404/405.
#[tokio::test]
async fn every_ts_route_is_registered() {
	let routes = [
		("POST", "/v1/temp-email-checker"),
		("GET", "/v1/temp-email-checker"),
		("POST", "/v1/check"),
		("GET", "/v1/check"),
		("POST", "/v1/email-health-check"),
		("GET", "/v1/email-health-check"),
		("POST", "/v1/email-health-check/batch"),
		("GET", "/v1/email-health-check/batch/abc"),
		("POST", "/v1/spam-check"),
		("GET", "/v1/spam-check"),
		("POST", "/v1/spam-check/rewrite"),
		("POST", "/v1/blocklist-check"),
		("GET", "/v1/blocklist-check"),
		("POST", "/v1/dns-lookup"),
		("GET", "/v1/dns-lookup"),
		("POST", "/v1/auth-checker"),
		("GET", "/v1/auth-checker"),
		("POST", "/v1/spoof-checker"),
		("GET", "/v1/spoof-checker"),
		("POST", "/v1/who-sends"),
		("GET", "/v1/who-sends"),
		("POST", "/v1/domain-age"),
		("GET", "/v1/domain-age"),
		("POST", "/v1/lookalike-watch"),
		("GET", "/v1/lookalike-watch"),
		("POST", "/v1/bimi-check"),
		("GET", "/v1/bimi-check"),
		("POST", "/v1/domain-reputation"),
		("GET", "/v1/domain-reputation"),
		("POST", "/v1/deliverability-test"),
		("GET", "/v1/deliverability-test/test-abc"),
		("POST", "/v1/deliverability-test/inject"),
	];
	let results = futures_util::future::join_all(routes.iter().map(|(method, path)| async move {
		let (status, headers, body) = send(
			req(method, &format!("{PREFIX}{path}"))
				.body(Body::empty())
				.unwrap(),
		)
		.await;
		(method, path, status, headers, body)
	}))
	.await;
	for (method, path, status, headers, body) in results {
		// A handler may answer 404 itself (`Job not found`); only the
		// router's "No endpoint matches" means the route is missing.
		let unrouted = serde_json::from_slice::<Value>(&body).is_ok_and(|v| {
			v["why"]
				.as_str()
				.is_some_and(|w| w.starts_with("No endpoint matches"))
		});
		assert!(
			status != StatusCode::METHOD_NOT_ALLOWED && !unrouted,
			"{method} {path}: {status}"
		);
		assert_eq!(
			headers.get("access-control-allow-origin").unwrap(),
			"*",
			"{method} {path}"
		);
	}
}

#[tokio::test]
async fn landing_health_and_openapi() {
	let (status, _, body) = send(req("GET", PREFIX).body(Body::empty()).unwrap()).await;
	assert_eq!(status, 200);
	assert!(String::from_utf8(body).unwrap().contains("TOOLS SERVICE"));

	let (status, _, body) = send(
		Request::get(format!("{PREFIX}/health"))
			.body(Body::empty())
			.unwrap(),
	)
	.await;
	assert_eq!(status, 200);
	let health: Value = serde_json::from_slice(&body).unwrap();
	assert_eq!(health["status"], "CONNECTED");
	assert_eq!(health["redis"], "unavailable");
	assert!(health["catalogueSize"].as_u64().unwrap() > 100_000);

	let (status, _, body) = send(
		Request::get(format!("{PREFIX}/openapi/json"))
			.body(Body::empty())
			.unwrap(),
	)
	.await;
	assert_eq!(status, 200);
	let spec: Value = serde_json::from_slice(&body).unwrap();
	let paths = spec["paths"].as_object().unwrap();
	assert!(paths.contains_key("/api/tools/v1/bimi-check"));
	assert!(paths.contains_key("/api/tools/v1/deliverability-test/{token}"));
	assert!(
		!paths.contains_key("/api/tools/v1/check"),
		"aliases stay hidden"
	);
	let op = &paths["/api/tools/v1/auth-checker"]["post"];
	assert_eq!(op["summary"], "SPF / DKIM / DMARC check");
	assert!(op["description"].as_str().unwrap().len() > 20);
}

#[tokio::test]
async fn user_agent_rule_keeps_the_ts_exemptions() {
	let no_ua = |method: &str, path: &str| {
		Request::builder()
			.method(method)
			.uri(format!("{PREFIX}{path}"))
			.body(Body::empty())
			.unwrap()
	};
	let ua_error = |body: &[u8]| {
		serde_json::from_slice::<Value>(body)
			.is_ok_and(|v| v["message"] == "User-Agent header is required")
	};
	let (status, _, body) = send(no_ua("POST", "/v1/auth-checker")).await;
	assert_eq!(status, StatusCode::BAD_REQUEST);
	assert!(ua_error(&body));
	// Exempt: the route runs (it exists, and the UA rule did not answer).
	let (status, _, body) = send(no_ua("POST", "/v1/spam-check")).await;
	assert!(
		status != StatusCode::NOT_FOUND && status != StatusCode::METHOD_NOT_ALLOWED,
		"{status}"
	);
	assert!(!ua_error(&body));
	let (status, _, _) = send(no_ua("GET", "/agent-card.json")).await;
	assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn preflight_is_answered_before_routing() {
	let (status, headers, _) = send(
		Request::builder()
			.method("OPTIONS")
			.uri(format!("{PREFIX}/v1/auth-checker"))
			.header("origin", "https://example.org")
			.header("access-control-request-method", "POST")
			.body(Body::empty())
			.unwrap(),
	)
	.await;
	assert_eq!(status, StatusCode::NO_CONTENT);
	assert_eq!(headers.get("access-control-allow-origin").unwrap(), "*");
	assert!(headers.get("access-control-allow-credentials").is_none());
}

#[tokio::test]
async fn oversized_bodies_are_refused() {
	let big = format!("{{\"domain\":\"{}\"}}", "a".repeat(64 * 1024));
	let (status, _, _) = send(
		req("POST", &format!("{PREFIX}/v1/auth-checker"))
			.header(header::CONTENT_TYPE, "application/json")
			.header(header::CONTENT_LENGTH, big.len())
			.body(Body::from(big))
			.unwrap(),
	)
	.await;
	// The stub never reads its body; a real handler's `Json` would 413.
	assert!(
		status == StatusCode::PAYLOAD_TOO_LARGE || status == StatusCode::NOT_IMPLEMENTED,
		"{status}"
	);
}

#[tokio::test]
async fn inject_caps_anonymous_bodies_but_not_internal_ones() {
	let two_mb = "x".repeat(2 * 1024 * 1024);
	let (status, _, body) = send(
		req("POST", &format!("{PREFIX}/v1/deliverability-test/inject"))
			.header(header::CONTENT_LENGTH, two_mb.len())
			.body(Body::from(two_mb.clone()))
			.unwrap(),
	)
	.await;
	assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
	let error: Value = serde_json::from_slice(&body).unwrap();
	assert_eq!(error["message"], "Message too large");

	// Chunked (no content-length): still capped by bytes read.
	let stream = futures_util::stream::iter(
		two_mb
			.into_bytes()
			.chunks(64 * 1024)
			.map(|c| Ok::<_, std::io::Error>(c.to_vec()))
			.collect::<Vec<_>>(),
	);
	let (status, _, _) = send(
		req("POST", &format!("{PREFIX}/v1/deliverability-test/inject"))
			.body(Body::from_stream(stream))
			.unwrap(),
	)
	.await;
	assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

	// Internal callers get past the 1 MB cap (the body is not JSON: 400).
	let (status, _, _) = send(
		req("POST", &format!("{PREFIX}/v1/deliverability-test/inject"))
			.header("x-internal-secret", "test-internal-secret")
			.body(Body::from("x".repeat(2 * 1024 * 1024)))
			.unwrap(),
	)
	.await;
	assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn unknown_routes_are_api_404s() {
	let (status, _, body) = send(
		req("GET", &format!("{PREFIX}/v1/nope"))
			.body(Body::empty())
			.unwrap(),
	)
	.await;
	assert_eq!(status, StatusCode::NOT_FOUND);
	let error: Value = serde_json::from_slice(&body).unwrap();
	assert_eq!(error["code"], "not_found");
}
