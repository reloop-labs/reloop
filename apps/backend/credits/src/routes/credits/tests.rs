//! Credits routes and subscribers against the local Postgres and Redis
//! (`bun docker:up`), including the port of `auth-smoke.test.ts`. Each test
//! creates its own organization, user and sessions and deletes them
//! afterwards, even on panic. Without the local stack they print a note and
//! pass.

use std::{future::Future, sync::Arc};

use axum::{
	Router,
	body::{Body, to_bytes},
	http::{Request, StatusCode, header},
};
use reloop_service::{
	auth::{
		PLATFORM_ADMIN_ROLE,
		keys::{SESSION_CACHE_REDIS_PREFIX, session_token_cache_key},
	},
	middleware::rate_limit::RateLimit,
};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{
	app::PREFIX,
	config::Config,
	models::EmailSentPayload,
	receive_charge::{ReceiveSkip, charge_receive_credits},
	state::AppState,
	subscribers::email::charge_email_sent,
};

struct Fixture {
	state: AppState,
	org: String,
	other_org: String,
	user: String,
	s: String,
}

async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut + Send + 'static,
	Fut: Future<Output = ()> + Send + 'static,
{
	let Ok(state) = crate::build_state(Arc::new(Config::from_env())) else {
		return;
	};
	if reloop_service::db::ping(&state.db).await.is_err() || state.redis.ping().await.is_err() {
		eprintln!("skipping: local Postgres / Redis not reachable");
		return;
	}
	let s = cuid2::create_id();
	let fixture = Arc::new(Fixture {
		org: format!("org_cr_test_{s}"),
		other_org: format!("org_cr_test_o_{s}"),
		user: format!("user_cr_test_{s}"),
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

	fn domain(&self) -> String {
		format!("dom_cr_test_{}", self.s)
	}

	async fn insert_rows(&self) {
		for org in [&self.org, &self.other_org] {
			self.exec(
				"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Credits test', $1, now())",
				&[org],
			)
			.await;
		}
		self.exec(
			"INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Test', $1 || '@example.test')",
			&[&self.user],
		)
		.await;
		self.exec(
			"INSERT INTO member (id, organization_id, user_id, role, created_at) \
			 VALUES ($1 || '_m', $2, $1, 'owner', now())",
			&[&self.user, &self.org],
		)
		.await;
		self.exec(
			"INSERT INTO domain (id, domain, organization_id, user_id) VALUES ($1, $1 || '.example.test', $2, $3)",
			&[&self.domain(), &self.org, &self.user],
		)
		.await;
	}

	async fn insert_email_log(&self, id: &str) {
		self.exec(
			"INSERT INTO email_log (id, message_id, organization_id, domain_id, from_email, to_emails, subject) \
			 VALUES ($1, $1, $2, $3, 'a@example.test', '[\"b@example.test\"]'::jsonb, 'Hi')",
			&[id, &self.org, &self.domain()],
		)
		.await;
	}

	async fn insert_inbound(&self, id: &str, status: &str) {
		let mailbox = format!("mbx_cr_test_{}", self.s);
		self.exec(
			"INSERT INTO mailbox (id, email, organization_id, domain_id) \
			 VALUES ($1, $1 || '@example.test', $2, $3) ON CONFLICT DO NOTHING",
			&[&mailbox, &self.org, &self.domain()],
		)
		.await;
		self.exec(
			"INSERT INTO inbound_email (id, mailbox_id, organization_id, from_email, to_emails, status) \
			 VALUES ($1, $2, $3, 'x@example.test', ARRAY['y@example.test'], $4::inbound_email_status)",
			&[id, &mailbox, &self.org, status],
		)
		.await;
	}

	async fn cleanup(&self) {
		for org in [&self.org, &self.other_org] {
			for statement in [
				"DELETE FROM credit_ledger WHERE organization_id = $1",
				"DELETE FROM email_send WHERE organization_id = $1",
				"DELETE FROM email_log WHERE organization_id = $1",
				"DELETE FROM inbound_email WHERE organization_id = $1",
				"DELETE FROM mailbox WHERE organization_id = $1",
				"DELETE FROM domain WHERE organization_id = $1",
				"DELETE FROM billing_period WHERE organization_id = $1",
				"DELETE FROM organization_credits WHERE organization_id = $1",
				"DELETE FROM organization_subscription WHERE organization_id = $1",
				"DELETE FROM organization_plan WHERE organization_id = $1",
				"DELETE FROM admin_audit_log WHERE organization_id = $1",
				"DELETE FROM member WHERE organization_id = $1",
				"DELETE FROM organization WHERE id = $1",
			] {
				let _ = sqlx::query(statement)
					.bind(org)
					.execute(&self.state.db)
					.await;
			}
		}
		let _ = sqlx::query("DELETE FROM \"user\" WHERE id = $1")
			.bind(&self.user)
			.execute(&self.state.db)
			.await;
		let cache = self.state.redis.cache(SESSION_CACHE_REDIS_PREFIX, 60);
		for kind in ["member", "admin", "noorg"] {
			cache
				.delete(&session_token_cache_key(&self.token(kind)))
				.await;
		}
	}

	fn token(&self, kind: &str) -> String {
		format!("crtest{kind}{}", self.s)
	}

	/// A cached session (what the auth service would have written).
	async fn session(&self, kind: &str, organization_id: Option<&str>, role: &str) -> String {
		let token = self.token(kind);
		self.state
			.redis
			.cache(SESSION_CACHE_REDIS_PREFIX, 60)
			.set(
				&session_token_cache_key(&token),
				&json!({
					"userId": self.user,
					"organizationId": organization_id,
					"platformRole": role,
					"authType": "session",
				}),
				Some(60),
			)
			.await;
		format!("reloop.session_token={token}.sig")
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
		cookie: Option<&str>,
		method: &str,
		path: &str,
		body: Option<Value>,
	) -> (StatusCode, Value) {
		let mut request = Request::builder()
			.method(method)
			.uri(format!("{PREFIX}{path}"))
			.header("user-agent", "credits-test");
		if let Some(cookie) = cookie {
			request = request.header(header::COOKIE, cookie);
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
		let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
		(
			status,
			serde_json::from_slice(&bytes).unwrap_or(Value::Null),
		)
	}

	async fn credits(&self) -> (i32, i32) {
		sqlx::query_as(
			"SELECT credits_used, credits_remaining FROM organization_credits \
			 WHERE organization_id = $1 AND status = 'active'",
		)
		.bind(&self.org)
		.fetch_one(&self.state.db)
		.await
		.unwrap()
	}
}

/// `auth-smoke.test.ts`: `auth` requires an organization, `authAdmin` a
/// platform admin.
#[tokio::test]
async fn auth_smoke() {
	with_fixture(|f| async move {
		let (status, _) = f.call(None, "GET", "/v1/usage", None).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);

		let member = f.session("member", Some(&f.org), "user").await;
		let (status, body) = f.call(Some(&member), "GET", "/v1/plan", None).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(body["plan"]["id"], "free");

		let (status, body) = f
			.call(
				Some(&member),
				"POST",
				"/v1/topup",
				Some(json!({ "organizationId": f.org, "amount": 5 })),
			)
			.await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
		assert_eq!(body["message"], "Unauthorized access");

		let no_org = f.session("noorg", None, "user").await;
		let (status, _) = f.call(Some(&no_org), "GET", "/v1/usage", None).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
		let (status, body) = f.call(Some(&no_org), "GET", "/v1/org-plans", None).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(
			body["plans"],
			json!([{ "organizationId": f.org, "planId": "free" }])
		);

		let admin = f.session("admin", None, PLATFORM_ADMIN_ROLE).await;
		let (status, body) = f
			.call(
				Some(&admin),
				"POST",
				"/v1/topup",
				Some(json!({ "organizationId": f.org, "amount": 1.5 })),
			)
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
		assert_eq!(body["message"], "Invalid top-up amount");
	})
	.await;
}

#[tokio::test]
async fn topup_writes_balance_ledger_and_audit() {
	with_fixture(|f| async move {
		let admin = f.session("admin", None, PLATFORM_ADMIN_ROLE).await;
		let (status, body) = f
			.call(
				Some(&admin),
				"POST",
				"/v1/topup",
				Some(json!({ "organizationId": f.org, "amount": 500 })),
			)
			.await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(body, json!({ "success": true }));
		assert_eq!(f.credits().await, (0, 6_500));

		let (status, _) = f
			.call(
				Some(&admin),
				"POST",
				"/v1/topup",
				Some(json!({ "organizationId": "org_does_not_exist", "amount": 5 })),
			)
			.await;
		assert_eq!(status, StatusCode::NOT_FOUND);

		let audit: (String, Value) = sqlx::query_as(
			"SELECT actor_user_id, metadata FROM admin_audit_log \
			 WHERE organization_id = $1 AND action = 'credits.topup'",
		)
		.bind(&f.org)
		.fetch_one(&f.state.db)
		.await
		.unwrap();
		assert_eq!(audit.0, f.user);
		assert_eq!(audit.1, json!({ "amount": 500, "reason": "Manual top-up" }));

		let member = f.session("member", Some(&f.org), "user").await;
		let (status, body) = f.call(Some(&member), "GET", "/v1/transactions", None).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		let latest = &body[0];
		assert_eq!(latest["entryType"], "manual_adjustment");
		assert_eq!(latest["delta"], 500);
		assert_eq!(latest["balanceAfter"], 6_500);
		assert_eq!(latest["reason"], "Manual top-up");
		assert!(latest.get("referenceId").is_none());
	})
	.await;
}

#[tokio::test]
async fn email_sent_is_charged_once() {
	with_fixture(|f| async move {
		let log_id = format!("log_cr_test_{}", f.s);
		f.insert_email_log(&log_id).await;
		let payload = EmailSentPayload {
			organization_id: f.org.clone(),
			email_log_id: log_id.clone(),
			recipient_count: 3,
			credits_reserved: None,
			prepaid_charged: None,
		};
		let snap = charge_email_sent(&f.state.db, &payload)
			.await
			.unwrap()
			.unwrap();
		assert_eq!((snap.credits_used, snap.credits_remaining), (3, 5_997));
		assert!(
			charge_email_sent(&f.state.db, &payload)
				.await
				.unwrap()
				.is_none()
		);
		assert_eq!(f.credits().await, (3, 5_997));

		// An event naming another organization than its log is skipped.
		let forged = EmailSentPayload {
			organization_id: f.other_org.clone(),
			..payload.clone()
		};
		assert!(
			charge_email_sent(&f.state.db, &forged)
				.await
				.unwrap()
				.is_none()
		);

		let member = f.session("member", Some(&f.org), "user").await;
		let (status, body) = f.call(Some(&member), "GET", "/v1/usage", None).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(body["subscription"]["creditsSent"], 3);
		assert_eq!(body["daily"]["sent"], 3);
		assert_eq!(body["resources"]["teamMembers"]["used"], 1);
	})
	.await;
}

#[tokio::test]
async fn received_mail_is_charged_once_and_only_for_its_organization() {
	with_fixture(|f| async move {
		let id = format!("inb_cr_test_{}", f.s);
		f.insert_inbound(&id, "received").await;
		let first = charge_receive_credits(&f.state.db, &f.org, &id)
			.await
			.unwrap()
			.unwrap();
		assert_eq!(first.charge.credits_remaining, 5_999);
		assert_eq!(
			charge_receive_credits(&f.state.db, &f.org, &id)
				.await
				.unwrap()
				.unwrap_err(),
			ReceiveSkip::AlreadyCharged
		);
		assert_eq!(
			charge_receive_credits(&f.state.db, &f.other_org, &id)
				.await
				.unwrap()
				.unwrap_err(),
			ReceiveSkip::OrganizationMismatch
		);
		let spam = format!("inb_cr_test_s_{}", f.s);
		f.insert_inbound(&spam, "spam").await;
		assert_eq!(
			charge_receive_credits(&f.state.db, &f.org, &spam)
				.await
				.unwrap()
				.unwrap_err(),
			ReceiveSkip::Spam
		);
		assert_eq!(f.credits().await, (1, 5_999));
	})
	.await;
}
