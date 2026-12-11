//! Test events and the listen relay through the real router, against the
//! local stack (Redis, NATS, Postgres; skipped when one is down). Callers
//! authenticate with API keys seeded straight into the shared credential
//! cache, so no auth service is needed.

use std::{sync::Arc, time::Duration};

use axum::{
	Router,
	body::{Body, BodyDataStream},
	http::{Request, StatusCode},
};
use futures_util::StreamExt;
use reloop_service::auth::{
	apikey::generate_api_key,
	keys::{SESSION_CACHE_REDIS_PREFIX, api_key_credential_cache_key, sha256_hex},
};
use reloop_webhook_delivery::secret::SecretCodec;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{
	config::Config,
	listen::{ListenResultMessage, MAX_STREAMS_PER_USER, result_subject},
	state::AppState,
};

struct Harness {
	state: AppState,
	app: Router,
	keys: Vec<String>,
}

impl Harness {
	async fn new() -> Option<Self> {
		let state =
			crate::build_state(Arc::new(Config::from_env()), SecretCodec::from_env()).ok()?;
		let up = state.redis.ping().await.is_ok()
			&& state.bus.ping().await.is_ok()
			&& reloop_service::db::ping(&state.db).await.is_ok();
		if !up {
			eprintln!("skipping: local stack not reachable");
			return None;
		}
		let app = crate::app::router().with_state(state.clone());
		Some(Self {
			state,
			app,
			keys: Vec::new(),
		})
	}

	/// An unrestricted API key for `user` in `org`, valid for this test only.
	async fn key(&mut self, user: &str, org: &str) -> String {
		let key = generate_api_key();
		let cache = self.state.redis.cache(SESSION_CACHE_REDIS_PREFIX, 300);
		let cache_key = api_key_credential_cache_key(&sha256_hex(&key));
		cache
			.set_strict(
				&cache_key,
				&json!({
					"userId": user,
					"organizationId": org,
					"apiKeyId": format!("key_test_{}", cuid2::create_id()),
					"expiresAtMs": null,
				}),
				Some(300),
			)
			.await
			.unwrap();
		self.keys.push(cache_key);
		key
	}

	async fn send(
		&self,
		method: &str,
		uri: &str,
		key: &str,
		body: Option<Value>,
	) -> axum::response::Response {
		let request = Request::builder()
			.method(method)
			.uri(uri)
			.header("x-api-key", key)
			.header("user-agent", "reloop-cli/test")
			.header("content-type", "application/json")
			.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
			.unwrap();
		self.app.clone().oneshot(request).await.unwrap()
	}

	async fn cleanup(self) {
		let cache = self.state.redis.cache(SESSION_CACHE_REDIS_PREFIX, 300);
		for key in &self.keys {
			cache.delete(key).await;
		}
	}
}

async fn json_body(response: axum::response::Response) -> Value {
	let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
		.await
		.unwrap();
	serde_json::from_slice(&bytes).unwrap()
}

async fn frame(body: &mut BodyDataStream) -> String {
	let bytes = tokio::time::timeout(Duration::from_secs(5), body.next())
		.await
		.expect("no frame")
		.unwrap()
		.unwrap();
	String::from_utf8(bytes.to_vec()).unwrap()
}

/// Opens a stream and returns its session id and body.
async fn open(h: &Harness, key: &str, forward_to: &str) -> (String, BodyDataStream) {
	let response = h
		.send(
			"GET",
			&format!("/v1/listen/stream?forwardTo={forward_to}"),
			key,
			None,
		)
		.await;
	assert_eq!(response.status(), StatusCode::OK);
	let mut body = response.into_body().into_data_stream();
	let ready = frame(&mut body).await;
	let data: Value = serde_json::from_str(
		ready
			.strip_prefix("event: ready\ndata: ")
			.unwrap()
			.trim_end(),
	)
	.unwrap();
	assert_eq!(data["heartbeatMs"], 15000);
	(data["sessionId"].as_str().unwrap().to_string(), body)
}

#[tokio::test]
async fn listen_relay_end_to_end() {
	let Some(mut h) = Harness::new().await else {
		return;
	};
	let org = format!("org_test_{}", cuid2::create_id());
	let owner = h.key("user_owner", &org).await;
	let owner_other_key = h.key("user_owner", &org).await;
	let teammate = h.key("user_teammate", &org).await;
	let outsider = h.key("user_owner", "org_someone_else").await;

	let (session_id, stream) = open(&h, &owner, "http://localhost:3000/hook").await;

	// Listed for the organization (any member), not for another org.
	let listed = json_body(h.send("GET", "/v1/listen/sessions", &teammate, None).await).await;
	assert_eq!(
		listed["sessions"],
		json!([{
			"sessionId": session_id,
			"forwardTo": "http://localhost:3000/hook",
			"client": "reloop-cli/test",
			"connectedAt": listed["sessions"][0]["connectedAt"],
		}])
	);
	let foreign = json_body(h.send("GET", "/v1/listen/sessions", &outsider, None).await).await;
	assert_eq!(foreign["sessions"], json!([]));

	let result = json!({"deliveryId": "wltd_abc123", "status": 200, "body": "ok", "durationMs": 7, "error": null});
	let path = format!("/v1/listen/sessions/{session_id}/results");

	// Only the owner may report.
	assert_eq!(
		h.send("POST", &path, &teammate, Some(result.clone()))
			.await
			.status(),
		StatusCode::FORBIDDEN
	);
	assert_eq!(
		h.send("POST", &path, &owner_other_key, Some(result.clone()))
			.await
			.status(),
		StatusCode::FORBIDDEN
	);
	assert_eq!(
		h.send("POST", &path, &outsider, Some(result.clone()))
			.await
			.status(),
		StatusCode::NOT_FOUND
	);
	// Ids that could widen a subject never reach NATS.
	let wildcard = h
		.send(
			"POST",
			"/v1/listen/sessions/wls_*/results",
			&owner,
			Some(result.clone()),
		)
		.await;
	assert_eq!(wildcard.status(), StatusCode::NOT_FOUND);
	let bad_delivery = h
		.send(
			"POST",
			&path,
			&owner,
			Some(
				json!({"deliveryId": "wltd_>", "status": 200, "body": null, "durationMs": 1, "error": null}),
			),
		)
		.await;
	assert_eq!(bad_delivery.status(), StatusCode::UNPROCESSABLE_ENTITY);

	// The owner's report reaches the sender's subject.
	let mut waiting = h
		.state
		.bus
		.subscribe_subject(result_subject(&session_id, "wltd_abc123"))
		.await
		.unwrap();
	let accepted = h.send("POST", &path, &owner, Some(result)).await;
	assert_eq!(accepted.status(), StatusCode::OK);
	assert_eq!(json_body(accepted).await, json!({"received": true}));
	let got: ListenResultMessage = waiting
		.next_json_timeout(Duration::from_secs(5))
		.await
		.unwrap();
	assert_eq!(got.body.as_deref(), Some("ok"));

	// Disconnect: presence goes away.
	drop(stream);
	let mut gone = false;
	for _ in 0..50 {
		let listed = json_body(h.send("GET", "/v1/listen/sessions", &teammate, None).await).await;
		if listed["sessions"] == json!([]) {
			gone = true;
			break;
		}
		tokio::time::sleep(Duration::from_millis(50)).await;
	}
	assert!(gone, "presence not removed after disconnect");
	h.cleanup().await;
}

#[tokio::test]
async fn streams_are_capped_per_user() {
	let Some(mut h) = Harness::new().await else {
		return;
	};
	let org = format!("org_test_{}", cuid2::create_id());
	let user = format!("user_cap_{}", cuid2::create_id());
	let key = h.key(&user, &org).await;
	let mut open_streams = Vec::new();
	for _ in 0..MAX_STREAMS_PER_USER {
		open_streams.push(open(&h, &key, "").await);
	}
	let refused = h.send("GET", "/v1/listen/stream", &key, None).await;
	assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
	open_streams.pop();
	let again = h.send("GET", "/v1/listen/stream", &key, None).await;
	assert_eq!(again.status(), StatusCode::OK);
	drop(again);
	drop(open_streams);
	h.cleanup().await;
}

#[tokio::test]
async fn test_event_routes_validate_then_authorize_then_load() {
	let Some(mut h) = Harness::new().await else {
		return;
	};
	let org = format!("org_test_{}", cuid2::create_id());
	let key = h.key("user_owner", &org).await;
	for path in ["/v1/sign-test-event", "/v1/send-test-event"] {
		let unauth = h
			.send(
				"POST",
				path,
				"rl_not_a_real_key_0000000000",
				Some(json!({})),
			)
			.await;
		assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED, "{path}");
		let bad_event = h
			.send(
				"POST",
				path,
				&key,
				Some(json!({"webhookId": "wh_1", "event": "nope", "payload": {}})),
			)
			.await;
		assert_eq!(
			bad_event.status(),
			StatusCode::UNPROCESSABLE_ENTITY,
			"{path}"
		);
		let missing = h
			.send(
				"POST",
				path,
				&key,
				Some(json!({"webhookId": "wh_missing", "event": "email.sent", "payload": {}})),
			)
			.await;
		assert_eq!(missing.status(), StatusCode::NOT_FOUND, "{path}");
		assert_eq!(json_body(missing).await["message"], "Webhook not found");
	}
	h.cleanup().await;
}
