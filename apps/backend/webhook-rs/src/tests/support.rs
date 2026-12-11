//! Fixtures for tests against the local stack (Postgres, Redis; NATS where
//! noted). Each test gets its own organization, users, domain and API keys;
//! [`with_fixture`] deletes them afterwards, even when the test panics. When
//! Postgres or Redis is unreachable the tests print a note and pass.

use std::{future::Future, sync::Arc};

use axum::{
	Router,
	body::{Body, to_bytes},
	http::{HeaderMap, Request, StatusCode, header},
};
use reloop_service::{
	auth::{apikey::hash_api_key, keys::SESSION_CACHE_REDIS_PREFIX},
	bus::Bus,
};
use reloop_webhook_delivery::secret::{KeyState, SecretCodec};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{config::Config, state::AppState};

/// A NATS URL nothing listens on: publishes fail fast, so tests never fan
/// events out to a locally running workflow.
pub const DEAD_NATS: &str = "nats://127.0.0.1:1";

pub const TEST_KEY: [u8; 32] = [7; 32];

pub struct Fixture {
	pub state: AppState,
	pub org: String,
	pub other_org: String,
	pub owner: String,
	pub member: String,
	pub domain_id: String,
	/// Session cookies for an owner and a plain member of `org`.
	pub owner_cookie: String,
	pub member_cookie: String,
	/// An unrestricted and a restricted API key of `org`.
	pub full_key: String,
	pub restricted_key: String,
	/// A session in `other_org`.
	pub outsider_cookie: String,
}

pub async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	with_fixture_on(DEAD_NATS, test).await;
}

/// Like [`with_fixture`] with a real NATS URL.
pub async fn with_fixture_on<F, Fut>(nats_url: &str, test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	let Some(fixture) = Fixture::create(nats_url).await else {
		return;
	};
	let fixture = Arc::new(fixture);
	let outcome = tokio::spawn(test(fixture.clone())).await;
	fixture.cleanup().await;
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

impl Fixture {
	async fn create(nats_url: &str) -> Option<Self> {
		let mut config = Config::from_env();
		config.nats_url = nats_url.to_string();
		let codec = SecretCodec::new(KeyState::Ok(TEST_KEY), false);
		let mut state = crate::build_state(Arc::new(config), codec).ok()?;
		state.bus = Bus::new(nats_url);
		if state.redis.ping().await.is_err() || reloop_service::db::ping(&state.db).await.is_err() {
			eprintln!("skipping: local Postgres / Redis not reachable");
			return None;
		}
		let s = cuid2::create_id();
		let fixture = Self {
			org: format!("org_whrs_{s}"),
			other_org: format!("org_whrs_other_{s}"),
			owner: format!("user_whrs_owner_{s}"),
			member: format!("user_whrs_member_{s}"),
			domain_id: format!("dom_whrs_{s}"),
			owner_cookie: format!("reloop.session_token=whrsowner{s}.sig"),
			member_cookie: format!("reloop.session_token=whrsmember{s}.sig"),
			outsider_cookie: format!("reloop.session_token=whrsoutsider{s}.sig"),
			full_key: format!("rl_test_full{s}abcdefgh"),
			restricted_key: format!("rl_test_restr{s}abcdefgh"),
			state,
		};
		fixture.insert_rows(&s).await;
		Some(fixture)
	}

	async fn insert_rows(&self, s: &str) {
		let db = &self.state.db;
		for org in [&self.org, &self.other_org] {
			sqlx::query(
				"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Rust webhook test', $1, now())",
			)
			.bind(org)
			.execute(db)
			.await
			.unwrap();
		}
		for user in [&self.owner, &self.member] {
			sqlx::query(
				"INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Test', $1 || '@example.test')",
			)
			.bind(user)
			.execute(db)
			.await
			.unwrap();
		}
		for (user, org, role) in [
			(&self.owner, &self.org, "member,owner"),
			(&self.member, &self.org, "member"),
			(&self.owner, &self.other_org, "owner"),
		] {
			sqlx::query(
				"INSERT INTO member (id, organization_id, user_id, role, created_at) VALUES ($1, $2, $3, $4, now())",
			)
			.bind(format!("mem_{}", cuid2::create_id()))
			.bind(org)
			.bind(user)
			.bind(role)
			.execute(db)
			.await
			.unwrap();
		}
		sqlx::query(
			"INSERT INTO domain (id, domain, organization_id, user_id) VALUES ($1, $2, $3, $4)",
		)
		.bind(&self.domain_id)
		.bind(format!("{s}.example.test"))
		.bind(&self.org)
		.bind(&self.owner)
		.execute(db)
		.await
		.unwrap();
		for (key, restricted) in [(&self.full_key, false), (&self.restricted_key, true)] {
			let id = format!("api_key_whrs{}", cuid2::create_id());
			sqlx::query(
				"INSERT INTO apikey (id, name, start, prefix, key, organization_id, user_id, enabled, \
				 rate_limit_enabled, rate_limit_time_window, rate_limit_max, request_count, remaining, \
				 created_at, updated_at) VALUES ($1, 'test', 'rl_test', 'rl_test', $2, $3, $4, true, \
				 true, 1000, 100, 0, 100, now(), now())",
			)
			.bind(&id)
			.bind(hash_api_key(key))
			.bind(&self.org)
			.bind(&self.member)
			.execute(db)
			.await
			.unwrap();
			if restricted {
				sqlx::query(
					"INSERT INTO api_key_scope (id, api_key_id, organization_id, domain_id, email) VALUES ($1, $2, $3, $4, NULL)",
				)
				.bind(format!("aks_{}", cuid2::create_id()))
				.bind(&id)
				.bind(&self.org)
				.bind(&self.domain_id)
				.execute(db)
				.await
				.unwrap();
			}
		}
		// Sessions come from the shared cache, as the auth service writes them.
		let sessions = self.state.redis.cache(SESSION_CACHE_REDIS_PREFIX, 120);
		for (cookie, user, org) in [
			(&self.owner_cookie, &self.owner, &self.org),
			(&self.member_cookie, &self.member, &self.org),
			(&self.outsider_cookie, &self.owner, &self.other_org),
		] {
			let token = session_token(cookie);
			sessions
				.set(
					&format!("session:token:{token}"),
					&json!({"userId": user, "organizationId": org, "platformRole": null, "authType": "session"}),
					Some(120),
				)
				.await;
		}
	}

	async fn cleanup(&self) {
		let db = &self.state.db;
		let sessions = self.state.redis.cache(SESSION_CACHE_REDIS_PREFIX, 120);
		for cookie in [
			&self.owner_cookie,
			&self.member_cookie,
			&self.outsider_cookie,
		] {
			sessions
				.delete(&format!("session:token:{}", session_token(cookie)))
				.await;
		}
		for key in [&self.full_key, &self.restricted_key] {
			sessions
				.delete(&format!("apikey:v1:{}", hash_api_key(key)))
				.await;
		}
		for org in [&self.org, &self.other_org] {
			for statement in [
				"DELETE FROM webhook WHERE organization_id = $1",
				"DELETE FROM apikey WHERE organization_id = $1",
				"DELETE FROM domain WHERE organization_id = $1",
				"DELETE FROM member WHERE organization_id = $1",
				"DELETE FROM organization WHERE id = $1",
			] {
				let _ = sqlx::query(statement).bind(org).execute(db).await;
			}
		}
		for user in [&self.owner, &self.member] {
			let _ = sqlx::query("DELETE FROM \"user\" WHERE id = $1")
				.bind(user)
				.execute(db)
				.await;
		}
	}

	pub fn app(&self) -> Router {
		crate::service(self.state.clone())
	}

	/// Creates a webhook as the owner and returns the response body.
	pub async fn create_webhook(&self, url: &str) -> Value {
		let reply = call(
			&self.app(),
			"POST",
			"/v1",
			Auth::Cookie(&self.owner_cookie),
			Some(json!({"description": format!("hook {}", cuid2::create_id()), "url": url, "events": ["email.sent"]})),
		)
		.await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		reply.body
	}

	pub async fn insert_delivery(&self, webhook_id: &str, replay_of: Option<&str>) -> String {
		let id = format!("whde_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO webhook_delivery (id, webhook_id, replay_of_delivery_id, event_type, event_data, \
			 status, request_url, attempt_number, max_attempts) \
			 VALUES ($1, $2, $3, 'email.sent', '{\"a\":1}', 'failed', 'https://example.com/h', 1, 7)",
		)
		.bind(&id)
		.bind(webhook_id)
		.bind(replay_of)
		.execute(&self.state.db)
		.await
		.unwrap();
		id
	}
}

fn session_token(cookie: &str) -> &str {
	cookie
		.trim_start_matches("reloop.session_token=")
		.split('.')
		.next()
		.unwrap()
}

#[derive(Clone, Copy)]
pub enum Auth<'a> {
	None,
	Cookie(&'a str),
	Key(&'a str),
}

pub struct Reply {
	pub status: StatusCode,
	pub headers: HeaderMap,
	pub body: Value,
}

pub async fn call(
	app: &Router,
	method: &str,
	path: &str,
	auth: Auth<'_>,
	body: Option<Value>,
) -> Reply {
	let mut request = Request::builder()
		.method(method)
		.uri(format!("{}{path}", crate::config::PREFIX))
		.header(header::USER_AGENT, "be-webhook-tests");
	match auth {
		Auth::None => {}
		Auth::Cookie(cookie) => request = request.header(header::COOKIE, cookie),
		Auth::Key(key) => request = request.header("x-api-key", key),
	}
	if body.is_some() {
		request = request.header(header::CONTENT_TYPE, "application/json");
	}
	let request = request
		.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
		.unwrap();
	let response = app.clone().oneshot(request).await.unwrap();
	let status = response.status();
	let headers = response.headers().clone();
	let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
	Reply {
		status,
		headers,
		body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
	}
}
