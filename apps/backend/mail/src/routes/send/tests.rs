//! Route-level tests: the `auth` macro's behaviour from
//! `test/auth-smoke.test.ts` (no credentials → the bare 401; a credential
//! that resolves reaches the handler) on every send route, body parsing,
//! and the OpenAPI operations against the TS document.

use std::sync::Arc;

use axum::{
	Router,
	body::{Body, to_bytes},
	http::{Request, StatusCode},
};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::config::test_config;

/// Not a known default (those only work with `NODE_ENV=development`).
const INTERNAL_SECRET: &str = "mail-rs-route-test-internal-secret";

fn app() -> Router {
	let config = crate::config::Config {
		internal_secret: INTERNAL_SECRET.into(),
		..test_config()
	};
	let state = crate::build_state(Arc::new(config)).expect("state");
	crate::app::router(&state.redis).with_state(state)
}

async fn call(request: Request<Body>) -> (StatusCode, Value) {
	let response = app().oneshot(request).await.expect("response");
	let status = response.status();
	let bytes = to_bytes(response.into_body(), usize::MAX)
		.await
		.expect("body");
	(
		status,
		serde_json::from_slice(&bytes).unwrap_or(Value::Null),
	)
}

fn post(path: &str) -> axum::http::request::Builder {
	Request::post(path).header("content-type", "application/json")
}

#[tokio::test]
async fn no_credentials_is_the_bare_401_on_every_send_route() {
	for path in ["/v1/send", "/v1/send/batch", "/v1/resend/email_1"] {
		let (status, body) = call(post(path).body(Body::from("{}")).unwrap()).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
		assert_eq!(
			body,
			json!({"message": "Authentication required"}),
			"{path}"
		);
	}
}

#[tokio::test]
async fn admin_resend_needs_a_platform_admin() {
	let (status, body) = call(
		post("/v1/admin/resend/email_1")
			.body(Body::empty())
			.unwrap(),
	)
	.await;
	assert_eq!(status, StatusCode::UNAUTHORIZED);
	assert_eq!(body["message"], "Unauthorized access");
}

/// An internal-secret caller with an organization passes `auth` and reaches
/// the handler, which validates the body before any dependency is used.
#[tokio::test]
async fn internal_secret_reaches_the_handler() {
	let internal = |path: &str, body: &str| {
		post(path)
			.header("x-internal-secret", INTERNAL_SECRET)
			.header("x-user-id", "user_1")
			.header("x-organization-id", "org_1")
			.body(Body::from(body.to_string()))
			.unwrap()
	};
	let (status, body) = call(internal(
		"/v1/send",
		r#"{"from":"nope","to":"a@b.co","subject":"x"}"#,
	))
	.await;
	assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
	assert_eq!(body["errors"][0]["path"], "/from");

	let (status, body) = call(internal("/v1/send/batch", "[]")).await;
	assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
	assert_eq!(body["errors"][0]["path"], "/");

	let (status, body) = call(internal("/v1/send", "{not json")).await;
	assert_eq!(status, StatusCode::BAD_REQUEST);
	assert_eq!(body["message"], "Malformed request body");

	// The resend has no body schema, but Elysia still parsed the body.
	let (status, body) = call(internal("/v1/resend/email_1", "{not json")).await;
	assert_eq!(status, StatusCode::BAD_REQUEST);
	assert_eq!(body["message"], "Malformed request body");

	// An empty JSON body is no body: the schema's 422, not a parse error.
	let (status, body) = call(internal("/v1/send", "")).await;
	assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
	assert_eq!(body["errors"][0]["path"], "/");
}

fn info(content_type: Option<&str>) -> RequestInfo {
	RequestInfo {
		method: "POST".into(),
		url: "http://localhost/api/mail/v1/send".into(),
		user_agent: None,
		ip_address: None,
		content_type: content_type.map(Into::into),
	}
}

#[test]
fn bodies_parse_like_elysia() {
	assert_eq!(
		parse_body(&info(Some("application/json")), br#"{"a":1}"#).unwrap(),
		Some(json!({"a": 1}))
	);
	// Recorded in Bun (Elysia 1.4): no content type, nothing parsed; the
	// parser is chosen by the type's 13th character.
	assert_eq!(parse_body(&info(None), b"[1]").unwrap(), None);
	assert_eq!(parse_body(&info(None), b"").unwrap(), None);
	assert_eq!(
		parse_body(&info(Some("text/plain")), b"hi").unwrap(),
		Some(json!("hi"))
	);
	assert_eq!(
		parse_body(&info(Some("text/html")), b"{}").unwrap(),
		Some(json!("{}"))
	);
	assert_eq!(
		parse_body(&info(Some("application/vnd.api+json")), b"{}").unwrap(),
		None
	);
	assert_eq!(
		parse_body(&info(Some("Application/JSON")), b"{}").unwrap(),
		None
	);
	assert_eq!(
		parse_body(&info(Some("application/json")), b"\xEF\xBB\xBF{}").unwrap(),
		Some(json!({}))
	);
	assert_eq!(
		parse_body(&info(Some("application/xml")), b"<a/>").unwrap(),
		Some(json!({"<a/>": ""}))
	);
	assert_eq!(
		parse_body(&info(Some("application/octet-stream")), b"abc").unwrap(),
		Some(json!({}))
	);
	assert_eq!(
		parse_body(
			&info(Some("application/x-www-form-urlencoded")),
			b"a=%zz+1&b=%FF&c=%41"
		)
		.unwrap(),
		Some(json!({"a": "%zz 1", "b": "%FF", "c": "A"}))
	);
	// Recorded in Bun: an empty JSON body is no body (then a 422 from the
	// schema), whitespace is malformed.
	assert_eq!(
		parse_body(&info(Some("application/json")), b"").unwrap(),
		None
	);
	assert_eq!(
		parse_body(&info(Some("application/json")), b"\n")
			.unwrap_err()
			.status
			.as_u16(),
		400
	);
	assert_eq!(
		parse_body(&info(Some("application/json")), b"{")
			.unwrap_err()
			.status
			.as_u16(),
		400
	);
	assert_eq!(
		parse_body(
			&info(Some("application/x-www-form-urlencoded")),
			b"from=a%40b.co&to=x%40y.co&to=z%40y.co&subject=Hi+there"
		)
		.unwrap(),
		Some(json!({"from": "a@b.co", "to": ["x@y.co", "z@y.co"], "subject": "Hi there"}))
	);
}

/// The operations carry the TS document's parameters, request bodies and
/// responses verbatim, plus their summary, description, tags and security.
#[test]
fn openapi_matches_the_ts_document() {
	let spec = serde_json::to_value(crate::app::openapi()).unwrap();
	let ts = &*TS_OPERATIONS;
	for (path, id) in [
		("/api/mail/v1/send", "postApiMailV1Send"),
		("/api/mail/v1/send/batch", "postApiMailV1SendBatch"),
		("/api/mail/v1/resend/{id}", "postApiMailV1ResendById"),
	] {
		let op = &spec["paths"][path]["post"];
		assert_eq!(op["operationId"], id);
		for key in ["parameters", "requestBody", "responses"] {
			let expected = ts[id]
				.get(key)
				.cloned()
				.map(|v| expected_after_utoipa(for_utoipa(v)));
			assert_eq!(op.get(key), expected.as_ref(), "{id} {key}");
		}
		assert_eq!(op["tags"], json!(["Mail"]));
		assert_eq!(op["security"], json!([{"apiKey": []}]));
	}
	let batch = &spec["paths"]["/api/mail/v1/send/batch"]["post"];
	assert_eq!(batch["summary"], "Send batch emails");
	assert_eq!(batch["parameters"][0]["name"], "x-batch-validation");
	assert_eq!(batch["parameters"][1]["schema"]["maxLength"], 256);
	assert!(
		spec["paths"]
			.get("/api/mail/v1/admin/resend/{id}")
			.is_none()
	);
}

/// `{"type": null}` is how [`for_utoipa`] passes `{}` through utoipa.
fn expected_after_utoipa(value: Value) -> Value {
	match value {
		Value::Array(items) => Value::Array(items.into_iter().map(expected_after_utoipa).collect()),
		Value::Object(object) if object.len() == 1 && object.get("type") == Some(&Value::Null) => {
			json!({})
		}
		Value::Object(object) => Value::Object(
			object
				.into_iter()
				.map(|(k, v)| (k, expected_after_utoipa(v)))
				.collect(),
		),
		other => other,
	}
}

#[test]
fn utoipa_rewrites() {
	assert_eq!(
		for_utoipa(
			json!({"properties": {"message": {"const": "x", "type": "string", "error": "e"}}})
		),
		json!({"properties": {"message": {"enum": ["x"], "type": "string"}}})
	);
	assert_eq!(
		for_utoipa(json!({"type": "object", "patternProperties": {"^(.*)$": {"type": "string"}}})),
		json!({"type": "object", "additionalProperties": {"type": "string"}})
	);
	assert_eq!(
		for_utoipa(json!({"patternProperties": {"^[a-z]+$": {}}})),
		json!({"additionalProperties": {"type": null}, "propertyNames": {"type": "string", "pattern": "^[a-z]+$"}})
	);
}
