//! Route tests against the local stack (`bun docker:up`): the port of
//! `test/auth-smoke.test.ts`, and an opt-in (`INBOX_DB_TESTS=1`, needs
//! Postgres, Redis and NATS) walk through the mailbox and label routes that
//! do not need Dovecot. Each test creates its own organization, user and
//! credentials and removes them afterwards, even on panic. Without the stack
//! they print a note and pass.

use std::{future::Future, sync::Arc};

use axum::{
	body::{Body, to_bytes},
	http::{Request, StatusCode, header},
};
use reloop_service::auth::{
	apikey::hash_api_key,
	keys::{
		API_KEY_PREFIX, SESSION_CACHE_REDIS_PREFIX, api_key_credential_cache_key,
		session_token_cache_key,
	},
};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{config::Config, config::PREFIX, state::AppState};

struct Fixture {
	state: AppState,
	org: String,
	user: String,
	s: String,
}

fn db_tests_enabled() -> bool {
	std::env::var("INBOX_DB_TESTS").as_deref() == Ok("1")
}

async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut + Send + 'static,
	Fut: Future<Output = ()> + Send + 'static,
{
	dotenvy::dotenv().ok();
	let Ok(state) = crate::build_state(Arc::new(Config::from_env())) else {
		return;
	};
	if reloop_service::db::ping(&state.db).await.is_err() || state.redis.ping().await.is_err() {
		eprintln!("skipping: local Postgres / Redis not reachable");
		return;
	}
	let s = cuid2::create_id();
	let fixture = Arc::new(Fixture {
		org: format!("org_ibx_test_{s}"),
		user: format!("user_ibx_test_{s}"),
		s,
		state,
	});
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
	async fn exec(&self, sql: &str, binds: &[&str]) {
		let mut query = sqlx::query(sql);
		for bind in binds {
			query = query.bind(*bind);
		}
		query.execute(&self.state.db).await.unwrap();
	}

	fn domain_id(&self) -> String {
		format!("dom_ibx_test_{}", self.s)
	}

	fn domain(&self) -> String {
		format!("ibx-{}.example.test", self.s)
	}

	async fn insert_rows(&self) {
		self.exec(
			"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Inbox test', $1, now())",
			&[&self.org],
		)
		.await;
		self.exec(
			"INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Test', $1 || '@example.test')",
			&[&self.user],
		)
		.await;
		self.exec(
			"INSERT INTO domain (id, domain, organization_id, user_id, is_sending_email_enabled, \
			 is_receiving_email_enabled) VALUES ($1, $2, $3, $4, true, true)",
			&[&self.domain_id(), &self.domain(), &self.org, &self.user],
		)
		.await;
	}

	async fn cleanup(&self) {
		for statement in [
			"DELETE FROM inbox_mailbox_selection WHERE organization_id = $1",
			"DELETE FROM email_label WHERE organization_id = $1",
			"DELETE FROM mailbox WHERE organization_id = $1",
			"DELETE FROM domain WHERE organization_id = $1",
			"DELETE FROM organization WHERE id = $1",
		] {
			let _ = sqlx::query(statement)
				.bind(&self.org)
				.execute(&self.state.db)
				.await;
		}
		let _ = sqlx::query("DELETE FROM \"user\" WHERE id = $1")
			.bind(&self.user)
			.execute(&self.state.db)
			.await;
		let cache = self.state.redis.cache(SESSION_CACHE_REDIS_PREFIX, 60);
		cache.delete(&session_token_cache_key(&self.token())).await;
		cache
			.delete(&api_key_credential_cache_key(&hash_api_key(
				&self.api_key(),
			)))
			.await;
	}

	fn token(&self) -> String {
		format!("ibxtest{}", self.s)
	}

	fn api_key(&self) -> String {
		format!("{API_KEY_PREFIX}_ibxtest{}", self.s)
	}

	/// A cached session with the organization (what the auth service writes).
	async fn session(&self) -> (String, String) {
		self.state
			.redis
			.cache(SESSION_CACHE_REDIS_PREFIX, 60)
			.set(
				&session_token_cache_key(&self.token()),
				&json!({
					"userId": self.user,
					"organizationId": self.org,
					"platformRole": "user",
					"authType": "session",
				}),
				Some(60),
			)
			.await;
		(
			header::COOKIE.to_string(),
			format!("reloop.session_token={}.sig", self.token()),
		)
	}

	/// A cached API key credential (what the api-key service writes).
	async fn key(&self) -> (String, String) {
		self.state
			.redis
			.cache(SESSION_CACHE_REDIS_PREFIX, 60)
			.set(
				&api_key_credential_cache_key(&hash_api_key(&self.api_key())),
				&json!({
					"userId": self.user,
					"organizationId": self.org,
					"apiKeyId": format!("key_ibx_test_{}", self.s),
				}),
				Some(60),
			)
			.await;
		("x-api-key".to_string(), self.api_key())
	}

	async fn call(
		&self,
		auth: Option<&(String, String)>,
		method: &str,
		path: &str,
		body: Option<Value>,
	) -> (StatusCode, Value) {
		let mut request = Request::builder()
			.method(method)
			.uri(format!("{PREFIX}{path}"))
			.header("user-agent", "inbox-test");
		if let Some((name, value)) = auth {
			request = request.header(name.as_str(), value.as_str());
		}
		let body = match body {
			Some(body) => {
				request = request.header(header::CONTENT_TYPE, "application/json");
				Body::from(body.to_string())
			}
			None => Body::empty(),
		};
		let response = crate::service(self.state.clone())
			.oneshot(request.body(body).unwrap())
			.await
			.unwrap();
		let status = response.status();
		let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
		(
			status,
			serde_json::from_slice(&bytes).unwrap_or(Value::Null),
		)
	}
}

/// `auth-smoke.test.ts`: a session with an organization and an API key get
/// through `auth`; no credentials is a 401.
#[tokio::test]
async fn auth_smoke() {
	with_fixture(|f| async move {
		let session = f.session().await;
		let (status, body) = f
			.call(Some(&session), "GET", "/v1/mailboxes/selected", None)
			.await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(body, json!({ "mailboxId": null, "folder": null }));

		let (status, _) = f.call(None, "GET", "/v1/mailboxes/selected", None).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);

		// Elysia: DELETE on the static path fell through to `/:id`.
		let (status, body) = f
			.call(Some(&session), "DELETE", "/v1/mailboxes/selected", None)
			.await;
		assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
		assert_eq!(body["message"], "Mailbox not found");

		let key = f.key().await;
		let (status, body) = f.call(Some(&key), "GET", "/v1/mailboxes/list", None).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(body, json!([]));
	})
	.await;
}

/// Create, read, update and select a mailbox, then labels on it.
#[tokio::test]
async fn mailbox_and_label_routes() {
	if !db_tests_enabled() {
		eprintln!("skipping: set INBOX_DB_TESTS=1");
		return;
	}
	with_fixture(|f| async move {
		let session = f.session().await;
		let email = format!("agent@{}", f.domain());

		let (status, body) = f
			.call(
				Some(&session),
				"POST",
				"/v1/mailboxes/create",
				Some(json!({ "domainId": "dom_missing", "email": email })),
			)
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
		assert_eq!(body["message"], "Domain not found");

		let (status, body) = f
			.call(
				Some(&session),
				"POST",
				"/v1/mailboxes/create",
				Some(json!({ "domainId": f.domain_id(), "email": "agent@other.test" })),
			)
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
		assert_eq!(body["message"], "Invalid email address");

		let (status, body) = f
			.call(
				Some(&session),
				"POST",
				"/v1/mailboxes/create",
				Some(json!({ "domainId": f.domain_id(), "email": email, "quota": "" })),
			)
			.await;
		assert_eq!(status, StatusCode::OK, "{body}");
		let id = body["id"].as_str().unwrap().to_string();
		assert!(id.starts_with("mbx_"));
		assert_eq!(
			body,
			json!({ "id": id, "email": email, "status": "active" })
		);

		// Same address again: 409; another one: over the free plan's cap.
		let (status, _) = f
			.call(
				Some(&session),
				"POST",
				"/v1/mailboxes/create",
				Some(json!({ "domainId": f.domain_id(), "email": email })),
			)
			.await;
		assert_eq!(status, StatusCode::CONFLICT);
		let (status, body) = f
			.call(
				Some(&session),
				"POST",
				"/v1/mailboxes/create",
				Some(json!({ "domainId": f.domain_id(), "email": format!("two@{}", f.domain()) })),
			)
			.await;
		assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
		assert_eq!(body["message"], "Inbox limit reached");

		let (status, body) = f
			.call(Some(&session), "GET", &format!("/v1/mailboxes/{id}"), None)
			.await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(body["quota"], "5 GB");
		assert_eq!(body["displayName"], Value::Null);
		assert_eq!(body["domainId"], f.domain_id());
		let keys: Vec<_> = body.as_object().unwrap().keys().cloned().collect();
		assert_eq!(
			keys,
			[
				"id",
				"email",
				"quota",
				"status",
				"displayName",
				"domainId",
				"createdAt",
				"updatedAt"
			]
		);

		let (status, body) = f
			.call(
				Some(&session),
				"PATCH",
				&format!("/v1/mailboxes/{id}"),
				Some(json!({})),
			)
			.await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(
			body,
			json!({ "success": true, "id": id, "message": "No changes" })
		);
		let (status, body) = f
			.call(
				Some(&session),
				"PATCH",
				&format!("/v1/mailboxes/{id}"),
				Some(json!({ "displayName": "Agent", "status": "disabled", "quota": "1 GB" })),
			)
			.await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(
			body,
			json!({ "success": true, "id": id, "status": "disabled" })
		);
		let (status, body) = f
			.call(
				Some(&session),
				"PATCH",
				&format!("/v1/mailboxes/{id}"),
				Some(json!({ "status": "active" })),
			)
			.await;
		assert_eq!(status, StatusCode::OK, "{body}");

		let (status, body) = f
			.call(Some(&session), "GET", "/v1/mailboxes/list", None)
			.await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(body[0]["displayName"], "Agent");
		assert_eq!(body[0]["quota"], "1 GB");

		let (status, body) = f
			.call(
				Some(&session),
				"PUT",
				"/v1/mailboxes/selected",
				Some(json!({ "mailboxId": "mbx_missing" })),
			)
			.await;
		assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
		let (status, body) = f
			.call(
				Some(&session),
				"PUT",
				"/v1/mailboxes/selected",
				Some(json!({ "mailboxId": id })),
			)
			.await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(body, json!({ "mailboxId": id, "folder": "inbox" }));
		let (_, body) = f
			.call(Some(&session), "GET", "/v1/mailboxes/selected", None)
			.await;
		assert_eq!(body, json!({ "mailboxId": id, "folder": "inbox" }));

		// Labels.
		let (status, body) = f
			.call(
				Some(&session),
				"POST",
				"/v1/labels",
				Some(json!({ "mailboxId": id, "name": "  Work  " })),
			)
			.await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(body["name"], "Work");
		assert_eq!(body["color"], "default");
		let label = body["id"].as_str().unwrap().to_string();
		let (status, _) = f
			.call(
				Some(&session),
				"POST",
				"/v1/labels",
				Some(json!({ "mailboxId": id, "name": "" })),
			)
			.await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

		let (status, body) = f
			.call(
				Some(&session),
				"PATCH",
				&format!("/v1/labels/{label}"),
				Some(json!({ "color": "red" })),
			)
			.await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(body["name"], "Work");
		assert_eq!(body["color"], "red");
		let (status, _) = f
			.call(
				Some(&session),
				"PATCH",
				"/v1/labels/lbl_missing",
				Some(json!({})),
			)
			.await;
		assert_eq!(status, StatusCode::NOT_FOUND);

		let (status, body) = f
			.call(
				Some(&session),
				"GET",
				&format!("/v1/labels?mailboxId={id}"),
				None,
			)
			.await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(body.as_array().unwrap().len(), 1);
		assert_eq!(body[0]["id"], label);
	})
	.await;
}
