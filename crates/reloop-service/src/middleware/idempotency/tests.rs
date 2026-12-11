//! The cases of `packages/auth/test/idempotency.test.ts`, plus the Redis
//! format shared with the TS plugin.

use std::{
	collections::HashMap,
	sync::{
		Mutex,
		atomic::{AtomicUsize, Ordering},
	},
};

use axum::{
	Json,
	http::{HeaderMap, StatusCode},
	routing::post,
};
use serde_json::json;
use tokio::sync::Notify;
use tower::ServiceExt;

use super::*;

#[derive(Default)]
struct MemoryStore {
	data: Mutex<HashMap<String, IdempotencyRecord>>,
	broken: bool,
}

impl MemoryStore {
	fn len(&self) -> usize {
		self.data.lock().unwrap().len()
	}
}

impl IdempotencyStore for Arc<MemoryStore> {
	async fn get(&self, key: &str) -> anyhow::Result<Option<IdempotencyRecord>> {
		anyhow::ensure!(!self.broken, "down");
		Ok(self.data.lock().unwrap().get(key).cloned())
	}

	async fn set(&self, key: &str, record: &IdempotencyRecord, _: u64) -> anyhow::Result<()> {
		self.data
			.lock()
			.unwrap()
			.insert(key.to_string(), record.clone());
		Ok(())
	}

	async fn set_if_absent(
		&self,
		key: &str,
		record: &IdempotencyRecord,
		_: u64,
	) -> anyhow::Result<bool> {
		anyhow::ensure!(!self.broken, "down");
		let mut data = self.data.lock().unwrap();
		if data.contains_key(key) {
			return Ok(false);
		}
		data.insert(key.to_string(), record.clone());
		Ok(true)
	}

	async fn delete(&self, key: &str) -> anyhow::Result<()> {
		self.data.lock().unwrap().remove(key);
		Ok(())
	}
}

#[derive(Clone, Default)]
struct Service {
	created: Arc<AtomicUsize>,
	slow: Arc<Notify>,
}

fn authed(headers: &HeaderMap) -> bool {
	headers.get("x-api-key").is_some_and(|v| v == "rl_good")
}

impl Service {
	fn app(&self, store: Arc<MemoryStore>) -> Router {
		let s = self.clone();
		let routes = Router::new()
			.route(
				"/things",
				post({
					let s = s.clone();
					move |headers: HeaderMap, Json(body): Json<Value>| async move {
						if !authed(&headers) {
							return ApiError::unauthenticated().into_response();
						}
						let n = s.created.fetch_add(1, Ordering::SeqCst) + 1;
						let body = json!({"id": format!("thing_{n}"), "name": body["name"]});
						(StatusCode::CREATED, Json(body)).into_response()
					}
				}),
			)
			.route(
				"/fails",
				post({
					let s = s.clone();
					move || async move {
						s.created.fetch_add(1, Ordering::SeqCst);
						ApiError::new(400, "bad").into_response()
					}
				}),
			)
			.route(
				"/slow",
				post({
					let s = s.clone();
					move || async move {
						s.slow.notified().await;
						s.created.fetch_add(1, Ordering::SeqCst);
						Json(json!({"ok": true}))
					}
				}),
			)
			.route(
				"/text",
				post({
					let s = s.clone();
					move || async move {
						s.created.fetch_add(1, Ordering::SeqCst);
						"plain"
					}
				}),
			)
			.route(
				"/own",
				post(move || async move {
					s.created.fetch_add(1, Ordering::SeqCst);
					Json(json!({"ok": true}))
				}),
			);
		let routes = Idempotency::with_store(store)
			.exclude_path_suffixes(&["/own"])
			.layer(routes);
		Router::new().nest("/api/test", routes)
	}

	fn created(&self) -> usize {
		self.created.load(Ordering::SeqCst)
	}
}

/// A POST as `server::serve` hands it to the router: trailing slashes
/// trimmed from the URI, the path as sent kept in `OriginalUri`.
fn request(path: &str, body: &str, headers: &[(&str, &str)]) -> Request {
	let sent = format!("/api/test{path}");
	let routed = sent.trim_end_matches('/').to_string();
	let mut builder = Request::post(routed);
	for (name, value) in [
		("content-type", "application/json"),
		("x-api-key", "rl_good"),
	] {
		if !headers.iter().any(|(n, _)| *n == name) {
			builder = builder.header(name, value);
		}
	}
	for (name, value) in headers {
		builder = builder.header(*name, *value);
	}
	let mut request = builder.body(Body::from(body.to_string())).unwrap();
	request
		.extensions_mut()
		.insert(OriginalUri(sent.parse().unwrap()));
	request
}

struct Reply {
	status: StatusCode,
	headers: HeaderMap,
	body: Value,
}

async fn send(app: &Router, request: Request) -> Reply {
	let response = app.clone().oneshot(request).await.unwrap();
	let status = response.status();
	let headers = response.headers().clone();
	let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
		.await
		.unwrap();
	let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
	Reply {
		status,
		headers,
		body,
	}
}

fn key(k: &str) -> (&'static str, &str) {
	("idempotency-key", k)
}

#[tokio::test]
async fn replays_the_first_response_without_rerunning_the_handler() {
	let s = Service::default();
	let app = s.app(Default::default());
	let first = send(&app, request("/things", r#"{"name":"a"}"#, &[key("k1")])).await;
	let second = send(&app, request("/things", r#"{"name":"a"}"#, &[key("k1")])).await;
	assert_eq!(first.status, StatusCode::CREATED);
	assert!(first.headers.get(IDEMPOTENT_REPLAYED_HEADER).is_none());
	assert_eq!(second.status, StatusCode::CREATED);
	assert_eq!(second.headers[IDEMPOTENT_REPLAYED_HEADER], "true");
	assert_eq!(second.headers["content-type"], "application/json");
	assert_eq!(second.body, first.body);
	assert_eq!(s.created(), 1);
}

#[tokio::test]
async fn key_order_and_trailing_slash_do_not_change_the_fingerprint() {
	let s = Service::default();
	let app = s.app(Default::default());
	send(
		&app,
		request("/things", r#"{"name":"a","x":1}"#, &[key("k1")]),
	)
	.await;
	let res = send(
		&app,
		request("/things/", r#"{"x":1.0,"name":"a"}"#, &[key("k1")]),
	)
	.await;
	assert_eq!(res.headers[IDEMPOTENT_REPLAYED_HEADER], "true");
	assert_eq!(s.created(), 1);
}

#[tokio::test]
async fn rejects_key_reuse_with_a_different_body_or_path() {
	let s = Service::default();
	let app = s.app(Default::default());
	send(&app, request("/things", r#"{"name":"a"}"#, &[key("k1")])).await;
	let res = send(&app, request("/things", r#"{"name":"b"}"#, &[key("k1")])).await;
	assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
	assert_eq!(res.body["code"], "idempotency_key_reused");
	assert_eq!(res.body["link"], DOCS_LINK);
	let res = send(&app, request("/slow", r#"{"name":"a"}"#, &[key("k1")])).await;
	assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
	assert_eq!(s.created(), 1);
}

#[tokio::test]
async fn concurrent_retry_gets_409_while_the_first_is_in_flight() {
	let s = Service::default();
	let store = Arc::new(MemoryStore::default());
	let app = s.app(store.clone());
	let first = tokio::spawn({
		let app = app.clone();
		async move { send(&app, request("/slow", "{}", &[key("k2")])).await }
	});
	while store.len() == 0 {
		tokio::task::yield_now().await;
	}
	let second = send(&app, request("/slow", "{}", &[key("k2")])).await;
	assert_eq!(second.status, StatusCode::CONFLICT);
	assert_eq!(second.headers["retry-after"], "1");
	assert_eq!(
		second.body,
		json!({
			"code": "idempotency_in_progress",
			"message": "Request with this Idempotency-Key is still in progress",
			"why": "An earlier request with the same key has not finished yet.",
			"fix": "Wait a moment and retry with the same key to get its result.",
			"link": DOCS_LINK,
		})
	);
	s.slow.notify_one();
	assert_eq!(first.await.unwrap().status, StatusCode::OK);
	let third = send(&app, request("/slow", "{}", &[key("k2")])).await;
	assert_eq!(third.headers[IDEMPOTENT_REPLAYED_HEADER], "true");
	assert_eq!(s.created(), 1);
}

#[tokio::test]
async fn failed_and_non_json_responses_release_the_key() {
	let s = Service::default();
	let store = Arc::new(MemoryStore::default());
	let app = s.app(store.clone());
	send(&app, request("/fails", "{}", &[key("k3")])).await;
	send(&app, request("/fails", "{}", &[key("k3")])).await;
	send(&app, request("/text", "{}", &[key("k3b")])).await;
	send(&app, request("/text", "{}", &[key("k3b")])).await;
	assert_eq!(s.created(), 4);
	assert_eq!(store.len(), 0);
}

#[tokio::test]
async fn auth_failures_do_not_leave_the_key_locked() {
	let s = Service::default();
	let store = Arc::new(MemoryStore::default());
	let app = s.app(store.clone());
	let res = send(
		&app,
		request(
			"/things",
			r#"{"name":"a"}"#,
			&[key("k4"), ("x-api-key", "rl_bad")],
		),
	)
	.await;
	assert_eq!(res.status, StatusCode::UNAUTHORIZED);
	assert_eq!(store.len(), 0);
}

#[tokio::test]
async fn a_dropped_request_releases_its_key() {
	let s = Service::default();
	let store = Arc::new(MemoryStore::default());
	let app = s.app(store.clone());
	let pending = tokio::spawn({
		let app = app.clone();
		async move { send(&app, request("/slow", "{}", &[key("k9")])).await }
	});
	while store.len() == 0 {
		tokio::task::yield_now().await;
	}
	// The client went away: the handler future is dropped.
	pending.abort();
	let _ = pending.await;
	for _ in 0..100 {
		if store.len() == 0 {
			break;
		}
		tokio::task::yield_now().await;
	}
	assert_eq!(store.len(), 0);
}

#[tokio::test]
async fn no_header_excluded_paths_and_oversized_keys() {
	let s = Service::default();
	let app = s.app(Default::default());
	send(&app, request("/things", r#"{"name":"a"}"#, &[])).await;
	send(&app, request("/things", r#"{"name":"a"}"#, &[key("  ")])).await;
	send(&app, request("/own", "{}", &[key("k5")])).await;
	send(&app, request("/own/", "{}", &[key("k5")])).await;
	assert_eq!(s.created(), 4);
	let long = "x".repeat(256);
	let res = send(&app, request("/things", r#"{"name":"a"}"#, &[key(&long)])).await;
	assert_eq!(res.status, StatusCode::BAD_REQUEST);
	assert_eq!(res.body["code"], "invalid_idempotency_key");
	assert_eq!(
		res.body["why"],
		"Idempotency-Key must be at most 255 characters."
	);
	let ok = "x".repeat(255);
	let res = send(&app, request("/things", r#"{"name":"a"}"#, &[key(&ok)])).await;
	assert_eq!(res.status, StatusCode::CREATED);
}

#[tokio::test]
async fn keys_are_scoped_per_credential() {
	let s = Service::default();
	let app = s.app(Default::default());
	send(&app, request("/things", r#"{"name":"a"}"#, &[key("k6")])).await;
	let other = send(
		&app,
		request(
			"/things",
			r#"{"name":"a"}"#,
			&[key("k6"), ("x-api-key", "rl_bad")],
		),
	)
	.await;
	assert_eq!(other.status, StatusCode::UNAUTHORIZED);
	assert!(other.headers.get(IDEMPOTENT_REPLAYED_HEADER).is_none());
}

#[tokio::test]
async fn fails_open_when_the_store_errors() {
	let s = Service::default();
	let store = Arc::new(MemoryStore {
		broken: true,
		..Default::default()
	});
	let app = s.app(store);
	for _ in 0..2 {
		let res = send(&app, request("/things", r#"{"name":"a"}"#, &[key("k7")])).await;
		assert_eq!(res.status, StatusCode::CREATED);
	}
	assert_eq!(s.created(), 2);
}

#[tokio::test]
async fn skips_non_json_bodies_and_other_methods() {
	let s = Service::default();
	let app = s.app(Default::default());
	for text in ["first", "second"] {
		let request = Request::post("/api/test/text")
			.header("content-type", "text/plain")
			.header("x-api-key", "rl_good")
			.header("idempotency-key", "same")
			.body(Body::from(text))
			.unwrap();
		send(&app, request).await;
	}
	assert_eq!(s.created(), 2);
}

#[tokio::test]
async fn without_content_type_the_body_fingerprints_as_null() {
	let s = Service::default();
	let store = Arc::new(MemoryStore::default());
	let app = s.app(store.clone());
	for body in ["a", "b"] {
		let request = Request::post("/api/test/own2")
			.header("x-api-key", "rl_good")
			.header("idempotency-key", "k8")
			.body(Body::from(body))
			.unwrap();
		send(&app, request).await;
	}
	// 404s are not routes, so nothing was claimed.
	assert_eq!(store.len(), 0);
	let request = Request::post("/api/test/slow")
		.header("x-api-key", "rl_good")
		.header("idempotency-key", "k8")
		.body(Body::empty())
		.unwrap();
	let pending = tokio::spawn({
		let app = app.clone();
		async move { send(&app, request).await }
	});
	while store.len() == 0 {
		tokio::task::yield_now().await;
	}
	let record = store.data.lock().unwrap().values().next().cloned().unwrap();
	assert_eq!(
		record,
		IdempotencyRecord::Pending {
			fingerprint: fingerprint("/api/test/slow", None)
		}
	);
	s.slow.notify_one();
	pending.await.unwrap();
}

#[test]
fn redis_keys_and_records_match_typescript() {
	let mut headers = HeaderMap::new();
	headers.insert("x-api-key", "rl_prod_abcdefghijklmnop".parse().unwrap());
	// From the TS formulas: `key:${sha256(apiKey).slice(0, 32)}` and sha256(rawKey).
	assert_eq!(
		principal(&headers).unwrap(),
		"key:91f9c015b594fbfa40ae24d2db74543a"
	);
	assert_eq!(
		sha256_hex("k1"),
		"6ab9f1eb8f7d3388f4f9d586f66e99fd54080df2c446f0e58668b09c08a16dd0"
	);
	let cookie: HeaderMap = [(
		axum::http::header::COOKIE,
		"reloop.session_token=tok.sig".parse().unwrap(),
	)]
	.into_iter()
	.collect();
	assert_eq!(
		principal(&cookie).unwrap(),
		format!("session:{}", &sha256_hex("tok")[..32])
	);
	assert_eq!(principal(&HeaderMap::new()), None);

	assert_eq!(
		serde_json::to_string(&IdempotencyRecord::Pending {
			fingerprint: "f".into()
		})
		.unwrap(),
		r#"{"state":"pending","fingerprint":"f"}"#
	);
	assert_eq!(
		serde_json::to_string(&IdempotencyRecord::Done {
			fingerprint: "f".into(),
			status: 201,
			body: json!({"id": "x"}),
		})
		.unwrap(),
		r#"{"state":"done","fingerprint":"f","status":201,"body":{"id":"x"}}"#
	);
	// A TS record whose handler returned `undefined` has no `body`.
	let parsed: IdempotencyRecord =
		serde_json::from_str(r#"{"state":"done","fingerprint":"f","status":200}"#).unwrap();
	assert!(matches!(
		parsed,
		IdempotencyRecord::Done {
			body: Value::Null,
			..
		}
	));
}

#[test]
fn header_values_are_read_like_the_fetch_api() {
	assert_eq!(js_trim(&latin1(b"\xa0 key \t")), "key");
	assert_eq!(js_trim(&latin1(b"\x85key")), "\u{85}key");
	assert_eq!(latin1(b"caf\xe9"), "café");
}

/// Against the local Redis: the record lands under the TS key with the TS
/// value, and a replay reads it back.
#[tokio::test]
async fn shares_records_with_the_ts_plugin_in_redis() {
	let url = crate::config::env_or("REDIS_URL", "redis://:reloop123@localhost:6379");
	let redis = Redis::open(&url).unwrap();
	if redis.ping().await.is_err() {
		eprintln!("skipping: Redis not reachable");
		return;
	}
	let api_key = format!("rl_test_{}", hex::encode(rand::random::<[u8; 12]>()));
	let raw_key = format!("rs-idem-{}", hex::encode(rand::random::<[u8; 8]>()));
	let routes = Router::new().route(
		"/v1/things",
		post(|| async { (StatusCode::CREATED, Json(json!({"id": "thing_1"}))) }),
	);
	let app = Router::new().nest("/api/test", Idempotency::new(&redis).layer(routes));
	let make = || {
		Request::post("/api/test/v1/things")
			.header("content-type", "application/json")
			.header("x-api-key", &api_key)
			.header("idempotency-key", &raw_key)
			.body(Body::from(r#"{"b":2,"a":1}"#))
			.unwrap()
	};
	send(&app, make()).await;
	let redis_key = format!(
		"idem:key:{}:{}",
		&sha256_hex(&api_key)[..32],
		sha256_hex(&raw_key)
	);
	let mut conn = redis.conn().await.unwrap();
	let (stored, ttl): (String, i64) = redis::pipe()
		.get(&redis_key)
		.ttl(&redis_key)
		.query_async(&mut conn)
		.await
		.unwrap();
	let expected_fingerprint = sha256_hex("POST /api/test/v1/things\n{\"a\":1,\"b\":2}");
	assert_eq!(
		stored,
		format!(
			r#"{{"state":"done","fingerprint":"{expected_fingerprint}","status":201,"body":{{"id":"thing_1"}}}}"#
		)
	);
	assert!(ttl > IDEMPOTENCY_TTL_SECONDS as i64 - 60, "{ttl}");
	let replay = send(&app, make()).await;
	assert_eq!(replay.headers[IDEMPOTENT_REPLAYED_HEADER], "true");
	let _: () = redis::cmd("DEL")
		.arg(&redis_key)
		.query_async(&mut conn)
		.await
		.unwrap();
}
