//! Fixtures and test doubles shared by the test modules.
//!
//! Each test gets its own organization, user and domain in the local
//! Postgres, and [`with_fixture`] deletes them (plus every cache entry and
//! rate-limit bucket the test touched) afterwards, even when it panics. When
//! Postgres or Redis is unreachable the tests print a note and pass.

use std::{
	future::Future,
	sync::{Arc, Mutex},
};

use axum::{
	Router,
	body::{Body, to_bytes},
	http::{HeaderMap, Request, StatusCode, header},
};
use reloop_service::{ApiResult, auth::apikey, middleware::rate_limit::RateLimit};
use serde_json::Value;
use tower::ServiceExt;

use crate::{
	app::{AppState, PREFIX},
	config::Config,
	credential::{Credential, CredentialCache, EventBus, KeyWithSecret},
	routes::api_key::{
		CREATE_LIMIT, DELETE_LIMIT, DISABLE_LIMIT, ENABLE_LIMIT, ROTATE_LIMIT, UPDATE_LIMIT,
		limit_key,
	},
};

pub struct Fixture {
	pub state: AppState,
	pub org: String,
	pub user: String,
	pub domain_id: String,
	pub domain: String,
}

/// Runs `test` with a fresh fixture and always cleans up, even on panic.
pub async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	let Some(fixture) = Fixture::create().await else {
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
	async fn create() -> Option<Self> {
		let state = crate::build_state(Arc::new(Config::from_env())).ok()?;
		if state.redis.ping().await.is_err() || reloop_service::db::ping(&state.db).await.is_err() {
			eprintln!("skipping: local Postgres / Redis not reachable");
			return None;
		}
		let suffix = cuid2::create_id();
		let fixture = Self {
			org: format!("org_rs_test_{suffix}"),
			user: format!("user_rs_test_{suffix}"),
			domain_id: format!("dom_rs_test_{suffix}"),
			domain: format!("{suffix}.example.test"),
			state,
		};
		fixture.insert_rows().await;
		Some(fixture)
	}

	async fn insert_rows(&self) {
		let db = &self.state.db;
		sqlx::query(
			"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Rust test', $1, now())",
		)
		.bind(&self.org)
		.execute(db)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Test', $1 || '@example.test')",
		)
		.bind(&self.user)
		.execute(db)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO domain (id, domain, organization_id, user_id) VALUES ($1, $2, $3, $4)",
		)
		.bind(&self.domain_id)
		.bind(&self.domain)
		.bind(&self.org)
		.bind(&self.user)
		.execute(db)
		.await
		.unwrap();
	}

	async fn cleanup(&self) {
		let db = &self.state.db;
		let ids: Vec<String> =
			sqlx::query_scalar("SELECT id FROM apikey WHERE organization_id = $1")
				.bind(&self.org)
				.fetch_all(db)
				.await
				.unwrap_or_default();
		for id in &ids {
			let _ = apikey::invalidate_by_api_key_id(&self.state.credential_cache, id).await;
		}
		if let Ok(mut conn) = self.state.redis.conn().await {
			let actors = ids
				.iter()
				.map(|id| format!("key:{id}"))
				.chain([format!("user:{}", self.user)]);
			for actor in actors {
				for limit in [
					CREATE_LIMIT,
					UPDATE_LIMIT,
					DELETE_LIMIT,
					ROTATE_LIMIT,
					ENABLE_LIMIT,
					DISABLE_LIMIT,
				] {
					let key = limit_key(&limit, &self.org, &actor);
					let _: redis::RedisResult<()> = redis::AsyncCommands::del(&mut conn, key).await;
				}
			}
		}
		// Scope rows cascade with their key, domain and organization.
		for statement in [
			"DELETE FROM apikey WHERE organization_id = $1",
			"DELETE FROM domain WHERE organization_id = $1",
			"DELETE FROM organization WHERE id = $1",
		] {
			sqlx::query(statement)
				.bind(&self.org)
				.execute(db)
				.await
				.unwrap();
		}
		for statement in [
			// Keys whose creator column a test rewrote still reference the user.
			"DELETE FROM apikey WHERE user_id = $1",
			"DELETE FROM \"user\" WHERE id = $1",
		] {
			sqlx::query(statement)
				.bind(&self.user)
				.execute(db)
				.await
				.unwrap();
		}
	}

	pub fn credential<'a, C: CredentialCache, B: EventBus>(
		&'a self,
		cache: &'a C,
		bus: &'a B,
	) -> Credential<'a, C, B> {
		Credential {
			db: &self.state.db,
			cache,
			bus,
		}
	}

	/// A key with full access, created with a working cache and bus.
	pub async fn create_key(&self, name: &str) -> KeyWithSecret {
		self.credential(&FakeCache::ok(), &FakeBus::ok())
			.create(&self.org, &self.user, name, &[])
			.await
			.unwrap()
	}

	/// Authenticates `secret` the way every service does (warming the cache).
	pub async fn authenticates(&self, secret: &str) -> bool {
		apikey::validate_api_key(secret, &self.state.credential_cache, &self.state.db)
			.await
			.is_some()
	}

	pub async fn enabled(&self, id: &str) -> bool {
		sqlx::query_scalar("SELECT enabled FROM apikey WHERE id = $1")
			.bind(id)
			.fetch_one(&self.state.db)
			.await
			.unwrap()
	}

	pub async fn name(&self, id: &str) -> Option<String> {
		sqlx::query_scalar("SELECT name FROM apikey WHERE id = $1")
			.bind(id)
			.fetch_one(&self.state.db)
			.await
			.unwrap()
	}

	/// `(domain_id, email)` of the key's stored restrictions.
	pub async fn scope_rows(&self, id: &str) -> Vec<(String, Option<String>)> {
		sqlx::query_as(
			"SELECT domain_id, email FROM api_key_scope WHERE api_key_id = $1 ORDER BY email",
		)
		.bind(id)
		.fetch_all(&self.state.db)
		.await
		.unwrap()
	}

	pub async fn key_count(&self) -> i64 {
		sqlx::query_scalar("SELECT count(*) FROM apikey WHERE organization_id = $1")
			.bind(&self.org)
			.fetch_one(&self.state.db)
			.await
			.unwrap()
	}

	/// The whole service, as `main` serves it.
	pub fn app(&self) -> Router {
		reloop_service::server::build(
			PREFIX,
			crate::app::router(),
			RateLimit::from_env(self.state.redis.clone()),
			self.state.clone(),
		)
	}
}

/// A credential cache that records revocations and can be made to fail.
#[derive(Default)]
pub struct FakeCache {
	fail: bool,
	/// `(hashed_key, api_key_id)` of each revoke.
	pub revoked: Mutex<Vec<(Option<String>, String)>>,
}

impl FakeCache {
	pub fn ok() -> Self {
		Self::default()
	}

	pub fn failing() -> Self {
		Self {
			fail: true,
			..Self::default()
		}
	}

	pub fn revoked(&self) -> Vec<(Option<String>, String)> {
		self.revoked.lock().unwrap().clone()
	}
}

impl CredentialCache for FakeCache {
	async fn revoke(&self, hashed_key: Option<&str>, api_key_id: &str) -> anyhow::Result<()> {
		self.revoked
			.lock()
			.unwrap()
			.push((hashed_key.map(str::to_string), api_key_id.to_string()));
		if self.fail {
			anyhow::bail!("redis down");
		}
		Ok(())
	}
}

/// An event bus that records what was published and can be made to fail.
#[derive(Default)]
pub struct FakeBus {
	fail: bool,
	pub published: Mutex<Vec<(String, Value)>>,
}

impl FakeBus {
	pub fn ok() -> Self {
		Self::default()
	}

	pub fn failing() -> Self {
		Self {
			fail: true,
			..Self::default()
		}
	}

	pub fn subjects(&self) -> Vec<String> {
		self.published
			.lock()
			.unwrap()
			.iter()
			.map(|(subject, _)| subject.clone())
			.collect()
	}
}

impl EventBus for FakeBus {
	async fn publish(&self, subject: &'static str, payload: &Value) -> anyhow::Result<()> {
		self.published
			.lock()
			.unwrap()
			.push((subject.to_string(), payload.clone()));
		if self.fail {
			anyhow::bail!("nats down");
		}
		Ok(())
	}
}

/// The HTTP status a handler would answer `result` with (200 on success).
pub fn status<T>(result: ApiResult<T>) -> u16 {
	match result {
		Ok(_) => 200,
		Err(error) => error.status.as_u16(),
	}
}

pub struct Reply {
	pub status: StatusCode,
	pub headers: HeaderMap,
	pub body: Value,
}

/// Sends one request to `app`. `path` is relative to [`PREFIX`]; `key` goes
/// in `x-api-key`; a `body` is sent as JSON.
pub async fn call(
	app: &Router,
	method: &str,
	path: &str,
	key: Option<&str>,
	body: Option<&str>,
) -> Reply {
	let mut request = Request::builder()
		.method(method)
		.uri(format!("{PREFIX}{path}"))
		.header(header::USER_AGENT, "be-api-key-tests");
	if let Some(key) = key {
		request = request.header("x-api-key", key);
	}
	if body.is_some() {
		request = request.header(header::CONTENT_TYPE, "application/json");
	}
	let request = request
		.body(Body::from(body.unwrap_or_default().to_string()))
		.unwrap();
	let response = app.clone().oneshot(request).await.unwrap();
	let status = response.status();
	let headers = response.headers().clone();
	let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
	let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
	Reply {
		status,
		headers,
		body,
	}
}
