//! End-to-end input handling for the spam, blocklist, BIMI, domain-age and
//! domain-reputation routes through the assembled app, with Redis
//! unreachable (limits and the DNS budget fail open, the Gemini budget fails
//! closed). Only paths that answer before any network lookup are exercised.

use std::sync::{Arc, LazyLock};

use axum::{
	Router,
	body::{Body, to_bytes},
	http::{Request, StatusCode, header},
};
use reloop_service::{cache::Redis, middleware::rate_limit::RateLimit};
use serde_json::Value;
use tower::ServiceExt;

use crate::{
	app::{PREFIX, build},
	config::Config,
	state::AppState,
};

static APP: LazyLock<Router> = LazyLock::new(|| {
	let mut config = Config::from_env();
	config.redis_url = "redis://127.0.0.1:1".into();
	config.gemini_api_key = None;
	build(
		AppState::new(Arc::new(config)).unwrap(),
		RateLimit::from_env(Redis::open("redis://127.0.0.1:1").unwrap()),
	)
});

async fn call(method: &str, path: &str, body: Option<&str>) -> (StatusCode, Value) {
	let mut request = Request::builder()
		.method(method)
		.uri(format!("{PREFIX}{path}"))
		.header(header::USER_AGENT, "reloop-test/1.0");
	if body.is_some() {
		request = request.header(header::CONTENT_TYPE, "application/json");
	}
	let request = request
		.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
		.unwrap();
	let response = APP.clone().oneshot(request).await.unwrap();
	let status = response.status();
	let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
	(
		status,
		serde_json::from_slice(&bytes).unwrap_or(Value::Null),
	)
}

#[tokio::test]
async fn spam_check_scores_and_validates() {
	let (status, body) = call(
		"POST",
		"/v1/spam-check",
		Some(r#"{"subject":"Hello","body":"Click here for a free gift"}"#),
	)
	.await;
	assert_eq!(status, StatusCode::OK);
	assert_eq!(body["metrics"]["triggerWordCount"], 2);
	let keys: Vec<&str> = body
		.as_object()
		.unwrap()
		.keys()
		.map(String::as_str)
		.collect();
	assert_eq!(
		keys,
		[
			"score",
			"grade",
			"verdict",
			"verdictLabel",
			"breakdown",
			"metrics",
			"categoryCounts",
			"detectedTriggers",
			"issues",
			"recommendations"
		]
	);

	let (status, body) = call("GET", "/v1/spam-check?subject=Hi&body=free", None).await;
	assert_eq!(
		(status, &body["metrics"]["triggerWordCount"]),
		(StatusCode::OK, &Value::from(1))
	);

	let long = format!(r#"{{"subject":"{}"}}"#, "a".repeat(1001));
	let (status, body) = call("POST", "/v1/spam-check", Some(&long)).await;
	assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
	assert_eq!(body["errors"][0]["path"], "/subject");
	let (status, _) = call("POST", "/v1/spam-check", Some("{nope")).await;
	assert_eq!(status, StatusCode::BAD_REQUEST);
	let (status, _) = call("POST", "/v1/spam-check", Some(r#"{"body":5}"#)).await;
	assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn rewrite_without_a_key_is_503() {
	let (status, body) = call("POST", "/v1/spam-check/rewrite", Some(r#"{"subject":"a"}"#)).await;
	assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
	assert_eq!(
		body["message"],
		"AI rewrite service is currently unavailable"
	);
}

#[tokio::test]
async fn bad_targets_and_domains_are_refused_before_any_lookup() {
	for (path, body, status, message) in [
		(
			"/v1/blocklist-check",
			r#"{"target":"   "}"#,
			400,
			"No target provided",
		),
		(
			"/v1/blocklist-check",
			r#"{"target":"notadomain"}"#,
			400,
			"Invalid domain or IP",
		),
		(
			"/v1/blocklist-check",
			r#"{"target":""}"#,
			422,
			"Invalid request",
		),
		(
			"/v1/bimi-check",
			r#"{"domain":" "}"#,
			400,
			"No domain provided",
		),
		(
			"/v1/bimi-check",
			r#"{"domain":"localhost"}"#,
			400,
			"Invalid domain",
		),
		(
			"/v1/domain-age",
			r#"{"domain":"  "}"#,
			400,
			"Domain parameter is required.",
		),
		(
			"/v1/domain-age",
			r#"{"domain":"192.0.2.1"}"#,
			400,
			"Please enter a valid domain name (e.g. acme.com). An IP address does not have registration age.",
		),
		(
			"/v1/domain-reputation",
			r#"{"domain":"  "}"#,
			400,
			"No domain provided",
		),
		(
			"/v1/domain-reputation",
			r#"{"domain":"svc.cluster.local"}"#,
			400,
			"Invalid domain",
		),
		(
			"/v1/domain-reputation",
			r#"{"domain":"0x7f.1"}"#,
			400,
			"Invalid domain",
		),
	] {
		let (got, json) = call("POST", path, Some(body)).await;
		assert_eq!(got.as_u16(), status, "{path} {body}");
		assert_eq!(json["message"], message, "{path} {body}");
	}
	let (status, json) = call("GET", "/v1/domain-age", None).await;
	assert_eq!(status, StatusCode::BAD_REQUEST);
	assert_eq!(json["link"], "https://reloop.sh/tools/domain-age");
	let (status, _) = call("GET", "/v1/domain-reputation", None).await;
	assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}
