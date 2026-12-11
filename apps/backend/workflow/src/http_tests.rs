//! The whole router against the local Postgres and Redis: status codes,
//! response shapes, the restricted-key 403, organization isolation and the
//! automation / event lifecycle. Enrollment queues its first step on a
//! throwaway BullMQ prefix (no worker runs), so nothing is sent.
//!
//! Each test gets its own organization, user, domain and API keys and
//! deletes them afterwards, even on panic. Without the local stack the tests
//! print a note and pass.

use std::{future::Future, sync::Arc};

use axum::{
	Router,
	body::{Body, to_bytes},
	http::{Request, StatusCode, header},
};
use reloop_service::{auth::apikey, middleware::rate_limit::RateLimit};
use reloop_webhook_delivery::secret::SecretCodec;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{
	config::{Config, PREFIX},
	engine::{AutomationQueue, Deps, Engine},
	state::AppState,
};

struct Fixture {
	state: AppState,
	queue: AutomationQueue,
	org: String,
	other_org: String,
	user: String,
	domain: String,
	key: String,
	restricted_key: String,
	other_key: String,
}

async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut + Send + 'static,
	Fut: Future<Output = ()> + Send + 'static,
{
	let Some(fixture) = Fixture::create().await else {
		return;
	};
	let fixture = Arc::new(fixture);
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
		let config = Arc::new(Config::from_env());
		let mut state = crate::build_state(config.clone(), SecretCodec::from_env()).ok()?;
		if reloop_service::db::ping(&state.db).await.is_err() || state.redis.ping().await.is_err() {
			eprintln!("skipping: local Postgres / Redis not reachable");
			return None;
		}
		let s = cuid2::create_id();
		let queue =
			AutomationQueue::named(&config.redis_url, &format!("wftest{s}"), "automation-queue");
		state.engine = Engine::with_deps(
			queue.clone(),
			Deps {
				mailer: state.engine.deps().mailer.clone(),
				enqueue: Arc::new(queue.clone()),
			},
		);
		Some(Self {
			state,
			queue,
			org: format!("org_wf_test_{s}"),
			other_org: format!("org_wf_test_o_{s}"),
			user: format!("user_wf_test_{s}"),
			domain: format!("{s}.example.test"),
			key: format!("rl_test_{s}_full"),
			restricted_key: format!("rl_test_{s}_scoped"),
			other_key: format!("rl_test_{s}_other"),
		})
	}

	fn suffix(&self) -> &str {
		self.org.trim_start_matches("org_wf_test_")
	}

	async fn exec(&self, sql: &str, binds: &[&str]) {
		let mut query = sqlx::query(sql);
		for bind in binds {
			query = query.bind(*bind);
		}
		query.execute(&self.state.db).await.unwrap();
	}

	async fn insert_rows(&self) {
		let s = self.suffix().to_string();
		for org in [&self.org, &self.other_org] {
			self.exec(
				"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Workflow test', $1, now())",
				&[org],
			)
			.await;
		}
		self.exec(
			"INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Test', $1 || '@example.test')",
			&[&self.user],
		)
		.await;
		let domain_id = format!("dom_wf_test_{s}");
		self.exec(
			"INSERT INTO domain (id, domain, organization_id, user_id, status) VALUES ($1, $2, $3, $4, 'active')",
			&[&domain_id, &self.domain, &self.org, &self.user],
		)
		.await;
		for (id, secret, org) in [
			(format!("api_key_wf_full_{s}"), &self.key, &self.org),
			(
				format!("api_key_wf_scoped_{s}"),
				&self.restricted_key,
				&self.org,
			),
			(
				format!("api_key_wf_other_{s}"),
				&self.other_key,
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
				&format!("aks_wf_{s}"),
				&format!("api_key_wf_scoped_{s}"),
				&self.org,
				&domain_id,
			],
		)
		.await;
	}

	async fn cleanup(&self) {
		for org in [&self.org, &self.other_org] {
			for statement in [
				"DELETE FROM automation_step_run WHERE organization_id = $1",
				"DELETE FROM automation_enrollment WHERE organization_id = $1",
				"DELETE FROM automation_version WHERE automation_id IN (SELECT id FROM automation WHERE organization_id = $1)",
				"DELETE FROM automation WHERE organization_id = $1",
				"DELETE FROM custom_event_property WHERE organization_id = $1",
				"DELETE FROM custom_event WHERE organization_id = $1",
				"DELETE FROM api_key_scope WHERE organization_id = $1",
				"DELETE FROM apikey WHERE organization_id = $1",
				"DELETE FROM contact WHERE organization_id = $1",
				"DELETE FROM domain WHERE organization_id = $1",
				"DELETE FROM organization WHERE id = $1",
			] {
				let _ = sqlx::query(statement)
					.bind(org)
					.execute(&self.state.db)
					.await;
			}
		}
		let cache = self
			.state
			.redis
			.cache(reloop_service::auth::keys::SESSION_CACHE_REDIS_PREFIX, 5);
		for secret in [&self.key, &self.restricted_key, &self.other_key] {
			let _ = apikey::invalidate(&cache, &apikey::hash_api_key(secret)).await;
		}
		let _ = sqlx::query("DELETE FROM \"user\" WHERE id = $1")
			.bind(&self.user)
			.execute(&self.state.db)
			.await;
		let _ = self.queue.obliterate().await;
	}

	fn app(&self) -> Router {
		reloop_service::server::build(
			PREFIX,
			crate::app::router(),
			RateLimit::from_env(self.state.redis.clone()),
			self.state.clone(),
		)
	}

	async fn call(
		&self,
		key: &str,
		method: &str,
		path: &str,
		body: Option<Value>,
	) -> (StatusCode, Value) {
		let mut request = Request::builder()
			.method(method)
			.uri(format!("{PREFIX}{path}"))
			.header("user-agent", "workflow-test");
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
		let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
			.await
			.unwrap();
		(
			status,
			serde_json::from_slice(&bytes).unwrap_or(Value::Null),
		)
	}
}

#[tokio::test]
async fn access_rules() {
	with_fixture(|f| async move {
		let (status, _) = f.call("", "GET", "/v1/automations", None).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
		for path in ["/v1/automations", "/v1/events"] {
			let (status, body) = f.call(&f.restricted_key, "GET", path, None).await;
			assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
			assert_eq!(body["message"], "This API key can't use automations");
			assert_eq!(body["code"], "forbidden");
		}
		let (status, body) = f
			.call(
				&f.restricted_key,
				"POST",
				"/v1/events/track",
				Some(json!({"event": "x", "email": "a@b.co"})),
			)
			.await;
		assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
		let (status, body) = f
			.call(&f.key, "GET", "/v1/automations?limit=101", None)
			.await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
		let (status, body) = f.call(&f.key, "GET", "/v1/automations", None).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(
			body,
			json!({"automations": [], "total": 0, "page": 1, "limit": 50})
		);
	})
	.await;
}

#[tokio::test]
async fn event_and_automation_lifecycle() {
	with_fixture(|f| async move {
		// Events.
		let (status, event) = f
			.call(
				&f.key,
				"POST",
				"/v1/events",
				Some(json!({"name": "Signed up", "properties": [{"name": "plan", "required": true}, {"name": "seats", "propertyType": "number"}]})),
			)
			.await;
		assert_eq!(status, StatusCode::CREATED, "{event}");
		assert_eq!(event["key"], "trigger.signed.up");
		assert_eq!(event["properties"][0]["name"], "plan");
		assert_eq!(event["properties"][1]["propertyType"], "number");
		let event_id = event["id"].as_str().unwrap().to_string();
		let (status, _) = f
			.call(&f.key, "POST", "/v1/events", Some(json!({"name": "Signed up"})))
			.await;
		assert_eq!(status, StatusCode::CONFLICT);
		let (status, by_key) = f.call(&f.key, "GET", "/v1/events/signed.up", None).await;
		assert_eq!(status, StatusCode::OK, "{by_key}");
		assert_eq!(by_key["id"], event_id.as_str());
		// Another organization can't see it.
		let (status, _) = f.call(&f.other_key, "GET", &format!("/v1/events/{event_id}"), None).await;
		assert_eq!(status, StatusCode::NOT_FOUND);
		let (status, list) = f.call(&f.key, "GET", "/v1/events", None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(list["total"], 1);

		// A looping flow is refused.
		let (status, body) = f
			.call(
				&f.key,
				"POST",
				"/v1/automations",
				Some(json!({
					"name": "Loop",
					"steps": [
						{"key": "start", "type": "trigger", "config": {"eventName": "signed.up"}},
						{"key": "a", "type": "delay", "config": {"amount": 0, "unit": "minutes"}},
						{"key": "b", "type": "delay", "config": {"amount": 0, "unit": "minutes"}}
					],
					"connections": [{"from": "start", "to": "a"}, {"from": "a", "to": "b"}, {"from": "b", "to": "a"}]
				})),
			)
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
		assert_eq!(body["message"], "Invalid workflow graph");

		// A draft from steps.
		let (status, draft) = f
			.call(
				&f.key,
				"POST",
				"/v1/automations",
				Some(json!({
					"name": " Welcome ",
					"steps": [
						{"key": "start", "type": "trigger", "config": {"eventName": "signed.up"}},
						{"key": "wait", "type": "delay", "config": {"amount": 1, "unit": "days"}}
					],
					"connections": [{"from": "start", "to": "wait"}]
				})),
			)
			.await;
		assert_eq!(status, StatusCode::CREATED, "{draft}");
		assert_eq!(draft["name"], "Welcome");
		assert_eq!(draft["status"], "draft");
		assert_eq!(draft["reentry"], "once");
		assert_eq!(draft["triggerEvent"], "trigger.signed.up");
		assert_eq!(draft["steps"][1], json!({"key": "wait", "type": "delay", "config": {"amount": 1, "unit": "days"}}));
		let id = draft["id"].as_str().unwrap().to_string();
		assert!(id.starts_with("auto_"));

		// A raw graph with a legacy send step from the org's domain.
		let from = format!("hi@{}", f.domain);
		let (status, updated) = f
			.call(
				&f.key,
				"PATCH",
				&format!("/v1/automations/{id}"),
				Some(json!({"description": "d", "graph": {
					"nodes": [
						{"id": "trigger", "type": "trigger", "position": {"x": 0, "y": 0}, "data": {"eventKey": "trigger.signed.up", "key": "start"}},
						{"id": "wait", "type": "delay", "position": {"x": 0, "y": 0}, "data": {"amount": 1, "unit": "days"}},
						{"id": "send", "type": "send_email", "position": {"x": 0, "y": 120}, "data": {"to": "{{contact.email}}", "from": from, "subject": "Hi"}}
					],
					"edges": [
						{"id": "e1", "source": "trigger", "target": "wait"},
						{"id": "e2", "source": "wait", "target": "send", "sourceHandle": null}
					]
				}})),
			)
			.await;
		assert_eq!(status, StatusCode::OK, "{updated}");
		assert_eq!(updated["description"], "d");
		assert_eq!(updated["graph"]["edges"][1]["sourceHandle"], Value::Null);
		assert_eq!(updated["graph"]["nodes"][2]["position"], json!({"x": 0, "y": 120}));

		// Not active yet: enrolling is refused.
		let enroll = format!("/v1/automations/{id}/enroll");
		let (status, _) = f.call(&f.key, "POST", &enroll, Some(json!({"email": "a@x.test"}))).await;
		assert_eq!(status, StatusCode::BAD_REQUEST);

		let (status, active) = f.call(&f.key, "POST", &format!("/v1/automations/{id}/activate"), None).await;
		assert_eq!(status, StatusCode::OK, "{active}");
		assert_eq!(active["status"], "active");
		assert!(active["activeVersionId"].as_str().unwrap().starts_with("autov_"));

		// Enroll by email: the contact is created; the first step waits a day.
		let (status, enrolled) = f
			.call(&f.key, "POST", &enroll, Some(json!({"email": "New@X.test", "firstName": "Ada"})))
			.await;
		assert_eq!(status, StatusCode::OK, "{enrolled}");
		assert_eq!(enrolled["contactCreated"], true);
		assert_eq!(enrolled["delayMs"], 86_400_000);
		assert_eq!(enrolled["enrollment"]["contactEmail"], "new@x.test");
		assert_eq!(enrolled["enrollment"]["status"], "active");
		let enrollment_id = enrolled["enrollment"]["id"].as_str().unwrap().to_string();
		let (status, again) = f.call(&f.key, "POST", &enroll, Some(json!({"email": "new@x.test"}))).await;
		assert_eq!(status, StatusCode::CONFLICT, "{again}");

		let (status, list) = f.call(&f.key, "GET", &format!("/v1/automations/{id}/enrollments?limit=1"), None).await;
		assert_eq!(status, StatusCode::OK, "{list}");
		assert_eq!(list["total"], 1);
		assert_eq!(list["hasMore"], false);
		assert_eq!(list["nextCursor"], Value::Null);
		let (status, detail) = f
			.call(&f.key, "GET", &format!("/v1/automations/{id}/enrollments/{enrollment_id}"), None)
			.await;
		assert_eq!(status, StatusCode::OK, "{detail}");
		assert_eq!(detail["trigger"], json!({"eventKey": null, "properties": {}}));
		assert_eq!(detail["emails"]["send"]["sent"], false);
		assert_eq!(detail["emails"]["send"]["problem"], Value::Null);
		assert_eq!(detail["emails"]["send"]["to"], "new@x.test");
		assert_eq!(detail["steps"][0]["nodeId"], "wait");
		// Other organizations get 404s.
		let (status, _) = f
			.call(&f.other_key, "GET", &format!("/v1/automations/{id}/enrollments/{enrollment_id}"), None)
			.await;
		assert_eq!(status, StatusCode::NOT_FOUND);

		// Track: properties are checked, then every matching automation starts.
		let (status, body) = f
			.call(&f.key, "POST", "/v1/events/track", Some(json!({"event": "signed.up", "email": "t@x.test"})))
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
		assert_eq!(body["why"], "Missing required property \"plan\".");
		let (status, tracked) = f
			.call(
				&f.key,
				"POST",
				"/v1/events/track",
				Some(json!({"event": "trigger.signed.up", "email": "t@x.test", "properties": {"plan": "pro", "seats": "3"}})),
			)
			.await;
		assert_eq!(status, StatusCode::OK, "{tracked}");
		assert_eq!(tracked["enrollments"], 1);
		assert_eq!(tracked["contactCreated"], true);
		assert_eq!(tracked["properties"], json!({"plan": "pro", "seats": 3}));

		let (status, metrics) = f.call(&f.key, "GET", &format!("/v1/automations/{id}/metrics?days=7"), None).await;
		assert_eq!(status, StatusCode::OK, "{metrics}");
		assert_eq!(metrics["runs"]["total"], 2);
		assert_eq!(metrics["runs"]["active"], 2);
		assert_eq!(metrics["daily"].as_array().unwrap().len(), 7);
		assert_eq!(metrics["daily"][6]["total"], 2);

		let (status, paused) = f.call(&f.key, "POST", &format!("/v1/automations/{id}/pause"), None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(paused["status"], "paused");
		let (status, deleted) = f.call(&f.key, "DELETE", &format!("/v1/automations/{id}"), None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(deleted, json!({"success": true, "id": id}));
		let (status, _) = f.call(&f.key, "GET", &format!("/v1/automations/{id}"), None).await;
		assert_eq!(status, StatusCode::NOT_FOUND);
		let (status, _) = f.call(&f.key, "DELETE", &format!("/v1/events/{event_id}"), None).await;
		assert_eq!(status, StatusCode::OK);
	})
	.await;
}
