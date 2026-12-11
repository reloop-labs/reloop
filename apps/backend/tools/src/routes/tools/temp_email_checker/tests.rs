//! Parity with the TS controller (`testdata/check.golden.json`, recorded
//! from `tempEmailCheckerController` against the [`FakeDns::golden`]
//! tables) and the TS unit tests.

use axum::{body::Bytes, http::Uri};
use serde_json::Value;

use super::{
	check_address, email_from_body, email_from_query, fixture::FakeDns, models::CheckVerdict,
};

const GOLDEN: &str = include_str!("testdata/check.golden.json");

#[tokio::test]
async fn matches_ts_golden() {
	let dns = FakeDns::golden();
	let golden: serde_json::Map<String, Value> = serde_json::from_str(GOLDEN).unwrap();
	assert!(golden.len() > 25);
	for (input, want) in golden {
		let got = check_address(&dns, &input).await.unwrap();
		// Compare the serialized text: key order and number format count.
		assert_eq!(
			serde_json::to_string(&got).unwrap(),
			serde_json::to_string(&want).unwrap(),
			"input {input:?}"
		);
	}
}

#[tokio::test]
async fn empty_and_long_input_are_400() {
	let dns = FakeDns::golden();
	let empty = check_address(&dns, " \u{FEFF}\t").await.unwrap_err();
	assert_eq!(empty.status.as_u16(), 400);
	assert_eq!(empty.body.message, "No address provided");
	let long = format!("{}@example.com", "a".repeat(400));
	let error = check_address(&dns, &long).await.unwrap_err();
	assert_eq!(error.body.message, "Input too long");
	assert_eq!(
		error.body.why.as_deref(),
		Some("An email address cannot exceed 400 characters.")
	);
	// Nothing reached DNS.
	assert_eq!(dns.mx_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn invalid_input_skips_dns() {
	let dns = FakeDns::golden();
	let result = check_address(&dns, "not-an-email").await.unwrap();
	assert_eq!(result.verdict, CheckVerdict::Invalid);
	assert_eq!(
		result.syntax_failure.as_deref(),
		Some("domain-single-label")
	);
	assert_eq!(dns.mx_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn request_validation_matches_typebox_statuses() {
	let body = |text: &str| email_from_body(Ok(Bytes::from(text.to_string())));
	assert_eq!(body(r#"{"email":"a@b.com"}"#).unwrap(), "a@b.com");
	assert_eq!(body(r#"{"email":"  "}"#).unwrap(), "  ");
	for bad in [r#"{"email":""}"#, r#"{}"#, r#"{"email":1}"#, "[]", ""] {
		assert_eq!(body(bad).unwrap_err().status.as_u16(), 422, "{bad}");
	}
	let long = format!(r#"{{"email":"{}"}}"#, "a".repeat(401));
	let error = body(&long).unwrap_err();
	assert_eq!(error.status.as_u16(), 422);
	assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/email");
	assert_eq!(body("{nope").unwrap_err().status.as_u16(), 400);

	let query = |q: &str| email_from_query(&q.parse::<Uri>().unwrap());
	assert_eq!(query("/x?email=a%40b.com").unwrap(), "a@b.com");
	assert_eq!(query("/x?email=a@b.com&email=c@d.com").unwrap(), "a@b.com");
	assert_eq!(query("/x").unwrap_err().status.as_u16(), 422);
	assert_eq!(query("/x?email=").unwrap_err().status.as_u16(), 422);
}

/// Through the assembled app (Redis unreachable, limits fail open): route
/// wiring, body cap and status codes. Invalid input never reaches DNS.
#[tokio::test]
async fn routes_through_the_app() {
	use std::sync::Arc;

	use axum::{
		body::{Body, to_bytes},
		http::{Request, header},
	};
	use reloop_service::{cache::Redis, middleware::rate_limit::RateLimit};
	use tower::ServiceExt;

	let mut config = crate::config::Config::from_env();
	config.redis_url = "redis://127.0.0.1:1".into();
	let state = crate::state::AppState::new(Arc::new(config)).unwrap();
	let app = crate::app::build(
		state,
		RateLimit::from_env(Redis::open("redis://127.0.0.1:1").unwrap()),
	);
	let send = |method: &str, path: &str, body: String| {
		let app = app.clone();
		let request = Request::builder()
			.method(method)
			.uri(format!("/api/tools{path}"))
			.header(header::USER_AGENT, "reloop-test/1.0")
			.header(header::CONTENT_TYPE, "application/json")
			.body(Body::from(body))
			.unwrap();
		async move {
			let response = app.oneshot(request).await.unwrap();
			let status = response.status().as_u16();
			let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
			(
				status,
				serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null),
			)
		}
	};

	let (status, body) = send("GET", "/v1/check?email=not-an-email", String::new()).await;
	assert_eq!(status, 200);
	assert_eq!(body["verdict"], "invalid");
	assert_eq!(body["confidence"], 1);
	let (status, body) = send(
		"POST",
		"/v1/temp-email-checker",
		r#"{"email":"   "}"#.into(),
	)
	.await;
	assert_eq!(
		(status, body["message"].as_str()),
		(400, Some("No address provided"))
	);
	let (status, _) = send("POST", "/v1/email-health-check", "{}".into()).await;
	assert_eq!(status, 422);
	let big = format!(r#"{{"email":"{}"}}"#, "a".repeat(20_000));
	let (status, _) = send("POST", "/v1/temp-email-checker", big).await;
	assert_eq!(status, 413);
	let (status, body) = send("GET", "/v1/lookalike-watch", String::new()).await;
	assert_eq!(
		(status, body["message"].as_str()),
		(400, Some("Domain parameter is required."))
	);
	assert_eq!(body["link"], "https://reloop.sh/tools/lookalike-watch");
	let (status, body) = send(
		"POST",
		"/v1/lookalike-watch",
		r#"{"domain":"10.0.0.1"}"#.into(),
	)
	.await;
	assert_eq!(status, 400);
	assert_eq!(
		body["message"],
		super::super::lookalike_watch::candidates::INVALID_DOMAIN
	);
	let (status, _) = send("GET", "/v1/email-health-check/batch/abc", String::new()).await;
	assert_eq!(status, 404);
}
