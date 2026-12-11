//! Fixtures shared by the tests.
//!
//! [`with_fixture`] gives each test its own organization, user, verified
//! domain and API key rows in the local Postgres and deletes them afterwards,
//! even when the test panics. When Postgres is unreachable the tests print a
//! note and pass.

use std::{future::Future, sync::Arc};

use axum::{
	Router,
	body::{Body, to_bytes},
	http::{Request, StatusCode, header},
};
use chrono::{NaiveDate, NaiveDateTime};
use reloop_service::{auth::apikey, middleware::rate_limit::RateLimit};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{
	app::PREFIX,
	config::Config,
	models::{CampaignRow, RecipientListRow},
	state::AppState,
};

fn at() -> NaiveDateTime {
	NaiveDate::from_ymd_opt(2030, 1, 2)
		.unwrap()
		.and_hms_opt(3, 4, 5)
		.unwrap()
}

/// A draft campaign row with every optional column empty.
pub fn campaign_row() -> CampaignRow {
	CampaignRow {
		id: "cmp_1".into(),
		organization_id: "org_1".into(),
		user_id: "user_1".into(),
		name: "Launch".into(),
		subject: "Hello".into(),
		preview_text: None,
		from_name: "Acme".into(),
		from_email: "hi@acme.test".into(),
		reply_to: None,
		status: "draft".into(),
		audience_type: "all".into(),
		audience_target_id: None,
		audience_target_name: None,
		csv_emails: json!([]),
		template_id: None,
		content: json!([]),
		content_html: String::new(),
		scheduled_at: None,
		started_at: None,
		sent_at: None,
		cancelled_at: None,
		recipient_count: 0,
		sent_count: 0,
		delivered_count: 0,
		opened_count: 0,
		clicked_count: 0,
		failed_count: 0,
		skipped_count: 0,
		last_error: None,
		deleted_at: None,
		created_at: at(),
		updated_at: at(),
	}
}

/// A pending recipient with no contact, log or clicks.
pub fn recipient_row() -> RecipientListRow {
	RecipientListRow {
		id: "crcp_1".into(),
		email: "a@x.test".into(),
		contact_id: None,
		status: "pending".into(),
		skip_reason: None,
		email_log_id: None,
		error: None,
		opened_at: None,
		clicked_at: None,
		created_at: at(),
		updated_at: at(),
		contact_first_name: None,
		contact_last_name: None,
		contact_status: None,
		contact_suppression_reason: None,
		email_log_status: None,
		click_count: 0,
		unique_click_count: 0,
	}
}

pub struct Fixture {
	pub state: AppState,
	pub org: String,
	pub other_org: String,
	pub user: String,
	pub domain_id: String,
	pub domain: String,
	pub other_domain_id: String,
	pub other_domain: String,
	/// Full-access key of `org`.
	pub key: String,
	/// Key of `org` restricted to `domain`.
	pub restricted_key: String,
	/// Full-access key of `other_org`.
	pub other_org_key: String,
}

/// Runs `test` with a fresh fixture and always cleans up, even on panic.
pub async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut + Send + 'static,
	Fut: Future<Output = ()> + Send + 'static,
{
	let Some(fixture) = Fixture::create().await else {
		return;
	};
	let fixture = Arc::new(fixture);
	// Rows are inserted inside the guarded task, so a failed insert is
	// cleaned up too.
	let task = fixture.clone();
	let outcome = tokio::spawn(async move {
		task.insert_rows().await;
		test(task).await;
	})
	.await;
	fixture.cleanup().await;
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

impl Fixture {
	async fn create() -> Option<Self> {
		let state = crate::build_state(Arc::new(Config::from_env())).ok()?;
		if reloop_service::db::ping(&state.db).await.is_err() || state.redis.ping().await.is_err() {
			eprintln!("skipping: local Postgres / Redis not reachable");
			return None;
		}
		let s = cuid2::create_id();
		let fixture = Self {
			org: format!("org_cmp_test_{s}"),
			other_org: format!("org_cmp_test_other_{s}"),
			user: format!("user_cmp_test_{s}"),
			domain_id: format!("dom_cmp_test_{s}"),
			domain: format!("{s}.example.test"),
			other_domain_id: format!("dom_cmp_test_o_{s}"),
			other_domain: format!("o{s}.example.test"),
			key: format!("rl_test_{s}_full"),
			restricted_key: format!("rl_test_{s}_scoped"),
			other_org_key: format!("rl_test_{s}_other"),
			state,
		};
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
		let s = self.org.trim_start_matches("org_cmp_test_");
		for org in [&self.org, &self.other_org] {
			self.exec(
				"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Campaigns test', $1, now())",
				&[org],
			)
			.await;
		}
		self.exec(
			"INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Test', $1 || '@example.test')",
			&[&self.user],
		)
		.await;
		for (id, name) in [
			(&self.domain_id, &self.domain),
			(&self.other_domain_id, &self.other_domain),
		] {
			self.exec(
				"INSERT INTO domain (id, domain, organization_id, user_id, status) \
				 VALUES ($1, $2, $3, $4, 'active')",
				&[id, name, &self.org, &self.user],
			)
			.await;
		}
		for (id, secret, org) in [
			(format!("api_key_full_{s}"), &self.key, &self.org),
			(
				format!("api_key_scoped_{s}"),
				&self.restricted_key,
				&self.org,
			),
			(
				format!("api_key_other_{s}"),
				&self.other_org_key,
				&self.other_org,
			),
		] {
			self.exec(
				"INSERT INTO apikey (id, name, start, prefix, key, organization_id, user_id, enabled, \
				 rate_limit_enabled, rate_limit_time_window, rate_limit_max, request_count, remaining, \
				 created_at, updated_at) \
				 VALUES ($1, 'test', 'rl_test', 'rl_', $2, $3, $4, true, false, 1000, 100, 0, 100, now(), now())",
				&[&id, &apikey::hash_api_key(secret), org, &self.user],
			)
			.await;
		}
		self.exec(
			"INSERT INTO api_key_scope (id, api_key_id, organization_id, domain_id) VALUES ($1, $2, $3, $4)",
			&[
				&format!("aks_{s}"),
				&format!("api_key_scoped_{s}"),
				&self.org,
				&self.domain_id,
			],
		)
		.await;
	}

	async fn cleanup(&self) {
		for org in [&self.org, &self.other_org] {
			for statement in [
				"DELETE FROM campaign_recipient WHERE organization_id = $1",
				"DELETE FROM campaign WHERE organization_id = $1",
				"DELETE FROM apikey WHERE organization_id = $1",
				"DELETE FROM contact WHERE organization_id = $1",
				"DELETE FROM template WHERE organization_id = $1",
				"DELETE FROM domain WHERE organization_id = $1",
				"DELETE FROM organization WHERE id = $1",
			] {
				let _ = sqlx::query(statement)
					.bind(org)
					.execute(&self.state.db)
					.await;
			}
		}
		for secret in [&self.key, &self.restricted_key, &self.other_org_key] {
			let cache = self
				.state
				.redis
				.cache(reloop_service::auth::keys::SESSION_CACHE_REDIS_PREFIX, 5);
			let _ = apikey::invalidate(&cache, &apikey::hash_api_key(secret)).await;
		}
		let _ = sqlx::query("DELETE FROM \"user\" WHERE id = $1")
			.bind(&self.user)
			.execute(&self.state.db)
			.await;
	}

	/// The whole service, as `main` serves it.
	pub fn app(&self) -> Router {
		reloop_service::server::build(
			PREFIX,
			crate::routes(&self.state),
			RateLimit::from_env(self.state.redis.clone()),
			self.state.clone(),
		)
	}

	/// `method path` with `key` and an optional JSON body: `(status, body)`.
	pub async fn call(
		&self,
		key: &str,
		method: &str,
		path: &str,
		body: Option<Value>,
	) -> (StatusCode, Value) {
		let mut request = Request::builder()
			.method(method)
			.uri(format!("{PREFIX}{path}"))
			.header("user-agent", "campaigns-test");
		if !key.is_empty() {
			request = request.header("x-api-key", key);
		}
		let body = match body {
			Some(body) => {
				request = request.header(header::CONTENT_TYPE, "application/json");
				Body::from(body.to_string())
			}
			None => Body::empty(),
		};
		let response = self
			.app()
			.oneshot(request.body(body).unwrap())
			.await
			.unwrap();
		let status = response.status();
		let bytes = to_bytes(response.into_body(), 64 * 1024 * 1024)
			.await
			.unwrap();
		(
			status,
			serde_json::from_slice(&bytes).unwrap_or(Value::Null),
		)
	}

	/// A draft created through the API with `from` (full-access key).
	pub async fn create_draft(&self, from: &str, extra: Value) -> Value {
		let mut body = json!({"name": "Test", "audienceType": "all", "subject": "Hi", "fromName": "Acme", "fromEmail": from});
		if let (Value::Object(body), Value::Object(extra)) = (&mut body, extra) {
			body.extend(extra);
		}
		let (status, created) = self.call(&self.key, "POST", "/v1/create", Some(body)).await;
		assert_eq!(status, StatusCode::OK, "{created}");
		created
	}

	/// Inserts a contact of `org`.
	pub async fn contact(&self, email: &str, status: &str) -> String {
		let id = format!("ct_{}", cuid2::create_id());
		self.exec(
			"INSERT INTO contact (id, organization_id, user_id, email, status) \
			 VALUES ($1, $2, $3, $4, $5::contact_status)",
			&[&id, &self.org, &self.user, email, status],
		)
		.await;
		id
	}

	pub async fn status_of(&self, id: &str) -> String {
		sqlx::query_scalar("SELECT status::text FROM campaign WHERE id = $1")
			.bind(id)
			.fetch_one(&self.state.db)
			.await
			.unwrap()
	}
}
