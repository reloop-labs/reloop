//! Fixtures shared by the test modules.
//!
//! Each test gets its own organization, user and domain (plus, for HTTP
//! tests, a membership and an API key) in the local Postgres. [`isolated`]
//! deletes them afterwards, with every email and activity row of the
//! organization, even when the test panics. When the stack is unreachable
//! the tests print a note and pass.

use std::{future::Future, sync::Arc};

use axum::{
	Router,
	body::{Body, to_bytes},
	http::{HeaderMap, Request, StatusCode, header},
};
use chrono::{NaiveDateTime, Utc};
use reloop_service::{
	auth::{
		AuthContext, AuthType, apikey,
		keys::{SESSION_CACHE_REDIS_PREFIX, session_token_cache_key},
	},
	cache::RedisCache,
	middleware::rate_limit::RateLimit,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::{
	app::{AppState, PREFIX},
	config::Config,
};

pub struct Fixture {
	pub state: AppState,
	pub org: String,
	pub user: String,
	pub user_email: String,
	pub domain_id: String,
	pub domain: String,
	pub key_id: String,
	pub key: String,
	/// A second organization whose rows the caller must never see.
	pub other_org: String,
	pub other_domain_id: String,
}

/// A fixture that can delete what it created.
pub trait Cleanup: Send + Sync + 'static {
	fn cleanup(&self) -> impl Future<Output = ()> + Send;
}

/// Runs `test` on `fixture`, then cleans up, even when `test` panics.
pub async fn isolated<T, F, Fut>(fixture: T, test: F)
where
	T: Cleanup,
	F: FnOnce(Arc<T>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	let fixture = Arc::new(fixture);
	let outcome = tokio::spawn(test(fixture.clone())).await;
	fixture.cleanup().await;
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

/// Runs `test` with a fresh HTTP fixture.
pub async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	if let Some(fixture) = Fixture::create().await {
		isolated(fixture, test).await;
	}
}

/// The service's state, or `None` (and a note) when Postgres is down.
pub async fn local_state() -> Option<AppState> {
	let state = crate::build_state(Arc::new(Config::from_env())).ok()?;
	if reloop_service::db::ping(&state.db).await.is_err() {
		eprintln!("skipping: local Postgres not reachable");
		return None;
	}
	Some(state)
}

/// The whole service over `state`, as `main` serves it.
pub fn app_for(state: AppState) -> Router {
	reloop_service::server::build(
		PREFIX,
		crate::app::router(),
		RateLimit::from_env(state.redis.clone()),
		state,
	)
}

pub async fn insert_organization(db: &PgPool, id: &str) {
	sqlx::query(
		"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Rust logs test', $1, now())",
	)
	.bind(id)
	.execute(db)
	.await
	.unwrap();
}

pub async fn insert_user(db: &PgPool, id: &str, email: &str) {
	sqlx::query(r#"INSERT INTO "user" (id, name, email) VALUES ($1, ' Test User ', $2)"#)
		.bind(id)
		.bind(email)
		.execute(db)
		.await
		.unwrap();
}

pub async fn insert_domain(
	db: &PgPool,
	id: &str,
	domain: &str,
	organization_id: &str,
	user_id: &str,
) {
	sqlx::query(
		"INSERT INTO domain (id, domain, organization_id, user_id) VALUES ($1, $2, $3, $4)",
	)
	.bind(id)
	.bind(domain)
	.bind(organization_id)
	.bind(user_id)
	.execute(db)
	.await
	.unwrap();
}

/// Deletes the organization and every row a test may have made for it.
/// Tables without a cascading foreign key to the organization go first;
/// the organization's delete cascades to the rest.
pub async fn delete_organization(db: &PgPool, organization_id: &str) {
	for statement in [
		"DELETE FROM activity_log WHERE organization_id = $1",
		"DELETE FROM email_send WHERE organization_id = $1",
		"DELETE FROM campaign WHERE organization_id = $1",
		"DELETE FROM email_log WHERE organization_id = $1",
		"DELETE FROM apikey WHERE organization_id = $1",
		"DELETE FROM member WHERE organization_id = $1",
		"DELETE FROM domain WHERE organization_id = $1",
		"DELETE FROM organization WHERE id = $1",
	] {
		if let Err(error) = sqlx::query(statement)
			.bind(organization_id)
			.execute(db)
			.await
		{
			eprintln!("test cleanup: {statement}: {error}");
		}
	}
}

pub async fn delete_user(db: &PgPool, user_id: &str) {
	let _ = sqlx::query(r#"DELETE FROM "user" WHERE id = $1"#)
		.bind(user_id)
		.execute(db)
		.await;
}

impl Fixture {
	async fn create() -> Option<Self> {
		let state = local_state().await?;
		if state.redis.ping().await.is_err() {
			eprintln!("skipping: local Redis not reachable");
			return None;
		}
		let suffix = cuid2::create_id();
		let key = apikey::generate_api_key();
		let fixture = Self {
			org: format!("org_rs_logs_{suffix}"),
			user: format!("user_rs_logs_{suffix}"),
			user_email: format!("owner_{suffix}@example.test"),
			domain_id: format!("dom_rs_logs_{suffix}"),
			domain: format!("{suffix}.example.test"),
			key_id: format!("key_rs_logs_{suffix}"),
			key,
			other_org: format!("org_rs_logs_other_{suffix}"),
			other_domain_id: format!("dom_rs_logs_other_{suffix}"),
			state,
		};
		fixture.insert_rows().await;
		Some(fixture)
	}

	async fn exec(&self, sql: &str, binds: &[&str]) {
		let mut query = sqlx::query(sql);
		for bind in binds {
			query = query.bind(*bind);
		}
		query.execute(&self.state.db).await.unwrap();
	}

	async fn insert_rows(&self) {
		let db = &self.state.db;
		for org in [&self.org, &self.other_org] {
			insert_organization(db, org).await;
		}
		insert_user(db, &self.user, &self.user_email).await;
		self.exec(
			"INSERT INTO member (id, organization_id, user_id, role, created_at) VALUES ($1 || '_m', $2, $1, 'owner', now())",
			&[&self.user, &self.org],
		)
		.await;
		insert_domain(db, &self.domain_id, &self.domain, &self.org, &self.user).await;
		let other_domain = format!("other.{}", self.domain);
		insert_domain(
			db,
			&self.other_domain_id,
			&other_domain,
			&self.other_org,
			&self.user,
		)
		.await;
		self.exec(
			"INSERT INTO apikey (id, name, start, prefix, key, organization_id, user_id, enabled, \
			 rate_limit_enabled, rate_limit_time_window, rate_limit_max, request_count, created_at, updated_at) \
			 VALUES ($1, 'Logs test', $2, 'rl_prod', $3, $4, $5, true, true, 1000, 100, 0, now(), now())",
			&[
				&self.key_id,
				&apikey::key_start(&self.key),
				&apikey::hash_api_key(&self.key),
				&self.org,
				&self.user,
			],
		)
		.await;
	}

	/// The whole service, as `main` serves it.
	pub fn app(&self) -> Router {
		app_for(self.state.clone())
	}

	/// The service with its configuration changed by `configure` (a short
	/// re-auth interval, ...).
	pub fn app_with(&self, configure: impl FnOnce(&mut Config)) -> Router {
		let mut config = Config::from_env();
		configure(&mut config);
		app_for(AppState {
			config: Arc::new(config),
			..self.state.clone()
		})
	}

	/// Restricts the fixture's API key to `email` on its domain, or to the
	/// whole domain when `None`.
	pub async fn restrict_key(&self, email: Option<&str>) {
		sqlx::query(
			"INSERT INTO api_key_scope (id, api_key_id, organization_id, domain_id, email, created_at) \
			 VALUES ('aks_' || $1, $2, $3, $4, $5, now())",
		)
		.bind(cuid2::create_id())
		.bind(&self.key_id)
		.bind(&self.org)
		.bind(&self.domain_id)
		.bind(email)
		.execute(&self.state.db)
		.await
		.unwrap();
	}

	/// A session cookie for the fixture's user in its organization, cached
	/// where the auth service would cache it. Removed on cleanup.
	pub async fn session_cookie(&self) -> String {
		let token = format!("tok_rs_logs_{}", self.org);
		let ctx = AuthContext {
			user_id: self.user.clone(),
			organization_id: Some(self.org.clone()),
			platform_role: None,
			auth_type: AuthType::Session,
			api_key_id: None,
		};
		self.credential_cache()
			.set(&session_token_cache_key(&token), &ctx, Some(120))
			.await;
		format!("reloop.session_token={token}.signature")
	}

	/// The auth service's credential cache (`reloop-session` prefix), where
	/// sessions and API keys are cached.
	pub fn credential_cache(&self) -> RedisCache {
		self.state
			.redis
			.cache(SESSION_CACHE_REDIS_PREFIX, crate::SESSION_TTL)
	}

	/// GET `path` (relative to [`PREFIX`]) with the fixture's API key.
	pub async fn get(&self, path: &str) -> Reply {
		call(&self.app(), "GET", path, Some(&self.key), None).await
	}

	/// Whether the local database has the request-capture columns of
	/// `email_event` (migration 0049); email detail tests need them.
	pub async fn has_request_capture(&self) -> bool {
		let present: bool = sqlx::query_scalar(
			"SELECT EXISTS (SELECT 1 FROM information_schema.columns \
			 WHERE table_name = 'email_event' AND column_name = 'request_headers')",
		)
		.fetch_one(&self.state.db)
		.await
		.unwrap();
		if !present {
			eprintln!(
				"skipping email detail checks: email_event.request_headers missing (run migration 0049)"
			);
		}
		present
	}

	/// Inserts an email log; returns its id.
	pub async fn email(&self, new: NewEmail<'_>) -> String {
		let id = format!("eml_rs_{}", cuid2::create_id());
		let org = new.org.unwrap_or(&self.org);
		let domain_id = if org == self.org {
			&self.domain_id
		} else {
			&self.other_domain_id
		};
		sqlx::query(
			"INSERT INTO email_log (id, message_id, organization_id, domain_id, from_email, to_emails, subject, \
			 status, error_message, attachments, tags, source, apikey_id, sent_at, delivered_at, created_at, updated_at) \
			 VALUES ($1, $1, $2, $3, $15, $4, $5, $6::email_status, $7, $8, $9, \
			 $10::email_send_source, $11, $12, $13, $14, $14)",
		)
		.bind(&id)
		.bind(org)
		.bind(domain_id)
		.bind(sqlx::types::Json(&new.to))
		.bind(new.subject)
		.bind(new.status)
		.bind(new.error)
		.bind(sqlx::types::Json(&new.attachments))
		.bind(sqlx::types::Json(&new.tags))
		.bind(new.source)
		.bind(new.apikey_id)
		.bind(new.sent_at)
		.bind(new.delivered_at)
		.bind(new.created_at)
		.bind(new.from)
		.execute(&self.state.db)
		.await
		.unwrap();
		id
	}

	pub async fn event(&self, email_log_id: &str, kind: &str, metadata: Value, at: NaiveDateTime) {
		sqlx::query(
			"INSERT INTO email_event (id, email_log_id, type, metadata, created_at) \
			 VALUES ('ev_rs_' || $1, $2, $3::email_event_type, $4, $5)",
		)
		.bind(cuid2::create_id())
		.bind(email_log_id)
		.bind(kind)
		.bind(sqlx::types::Json(metadata))
		.bind(at)
		.execute(&self.state.db)
		.await
		.unwrap();
	}

	/// Inserts an activity log row; returns its id.
	pub async fn activity(&self, new: NewActivity<'_>) -> String {
		let id = format!("req_rs_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO activity_log (id, event, level, organization_id, metadata, request_details, request_body, \
			 status_code, created_at, actor_type, actor_id, resource_type, resource_id, service, action, environment) \
			 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, 'production')",
		)
		.bind(&id)
		.bind(new.event)
		.bind(new.level)
		.bind(new.org.unwrap_or(&self.org))
		.bind(sqlx::types::Json(&new.metadata))
		.bind(sqlx::types::Json(&new.request_details))
		.bind(sqlx::types::Json(&new.request_body))
		.bind(new.status_code)
		.bind(new.created_at.and_utc())
		.bind(new.actor_type)
		.bind(new.actor_id)
		.bind(new.resource_type)
		.bind(new.resource_id)
		.bind(new.service)
		.bind(new.action)
		.execute(&self.state.db)
		.await
		.unwrap();
		id
	}
}

impl Cleanup for Fixture {
	async fn cleanup(&self) {
		let _ =
			apikey::invalidate(&self.credential_cache(), &apikey::hash_api_key(&self.key)).await;
		let token = format!("tok_rs_logs_{}", self.org);
		self.credential_cache()
			.delete(&session_token_cache_key(&token))
			.await;
		for org in [&self.org, &self.other_org] {
			delete_organization(&self.state.db, org).await;
		}
		delete_user(&self.state.db, &self.user).await;
	}
}

pub struct NewEmail<'a> {
	pub org: Option<&'a str>,
	pub from: &'a str,
	pub to: Vec<&'a str>,
	pub subject: &'a str,
	pub status: &'a str,
	pub error: Option<&'a str>,
	pub attachments: Value,
	pub tags: Value,
	pub source: &'a str,
	pub apikey_id: Option<&'a str>,
	pub sent_at: Option<NaiveDateTime>,
	pub delivered_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
}

impl Default for NewEmail<'_> {
	fn default() -> Self {
		Self {
			org: None,
			from: "sender@example.test",
			to: vec!["someone@example.test"],
			subject: "Hello",
			status: "delivered",
			error: None,
			attachments: json!([]),
			tags: json!([]),
			source: "transactional",
			apikey_id: None,
			sent_at: None,
			delivered_at: None,
			created_at: Utc::now().naive_utc(),
		}
	}
}

pub struct NewActivity<'a> {
	pub org: Option<&'a str>,
	pub event: &'a str,
	pub level: &'a str,
	pub metadata: Value,
	pub request_details: Value,
	pub request_body: Value,
	pub status_code: Option<i32>,
	pub created_at: NaiveDateTime,
	pub actor_type: &'a str,
	pub actor_id: Option<&'a str>,
	pub resource_type: &'a str,
	pub resource_id: Option<&'a str>,
	pub service: &'a str,
	pub action: &'a str,
}

impl Default for NewActivity<'_> {
	fn default() -> Self {
		Self {
			org: None,
			event: "domain.created",
			level: "info",
			metadata: json!({}),
			request_details: json!({}),
			request_body: json!({}),
			status_code: Some(200),
			created_at: Utc::now().naive_utc(),
			actor_type: "user",
			actor_id: None,
			resource_type: "domain",
			resource_id: None,
			service: "domain",
			action: "created",
		}
	}
}

/// `2026-03-04T05:06:07Z` as a naive UTC timestamp.
pub fn at(iso: &str) -> NaiveDateTime {
	chrono::DateTime::parse_from_rfc3339(iso)
		.unwrap()
		.naive_utc()
}

/// A random client address, so the per-IP limits (failed authentications
/// especially) never carry over between tests or runs.
pub fn test_ip() -> String {
	let [a, b, c] = rand::random::<[u8; 3]>();
	format!("10.{a}.{b}.{c}")
}

pub struct Reply {
	pub status: StatusCode,
	pub headers: HeaderMap,
	pub body: Value,
	pub text: String,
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
	let content_type = body.map(|_| "application/json");
	call_as(
		app,
		method,
		path,
		key,
		content_type,
		body.unwrap_or_default(),
	)
	.await
}

/// [`call`] with a body of any content type (`None`: no header).
pub async fn call_as(
	app: &Router,
	method: &str,
	path: &str,
	key: Option<&str>,
	content_type: Option<&str>,
	body: &str,
) -> Reply {
	let mut request = Request::builder()
		.method(method)
		.uri(format!("{PREFIX}{path}"))
		.header(header::USER_AGENT, "be-logs-tests")
		.header("x-forwarded-for", test_ip());
	if let Some(key) = key {
		request = request.header("x-api-key", key);
	}
	if let Some(content_type) = content_type {
		request = request.header(header::CONTENT_TYPE, content_type);
	}
	let request = request.body(Body::from(body.to_string())).unwrap();
	let response = app.clone().oneshot(request).await.unwrap();
	let status = response.status();
	let headers = response.headers().clone();
	let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
	let text = String::from_utf8_lossy(&bytes).to_string();
	let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
	Reply {
		status,
		headers,
		body,
		text,
	}
}
