//! Route-level tests for SMTP providers against the local stack (skip when
//! Postgres is down).

use axum::{
	body::{Body, to_bytes},
	http::{Request, StatusCode},
};
use reloop_service::billing::is_self_hosted;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{
	db::{self, NewSmtpProvider},
	delete::delete,
	models::UpdateBody,
	provider::{assert_smtp_provider_quota, find_org_smtp_provider, get_smtp_provider_limit},
	test::test_provider,
	update::update,
};
use crate::test_support::{router, test_state, with_db};

async fn insert_provider(fx: &crate::test_support::Fixture, org: &str, host: &str) -> String {
	let mut conn = fx.state.db.acquire().await.unwrap();
	db::insert(
		&mut conn,
		NewSmtpProvider {
			organization_id: org,
			name: "relay",
			host,
			port: 587,
			security: "starttls",
			username: "user",
			password_enc: "enc:not-a-real-secret",
		},
	)
	.await
	.unwrap()
	.id
}

/// drizzle refused an empty `.set()`: a body with only `domain` (or none)
/// answered 500 and attached nothing.
#[tokio::test]
async fn an_update_with_only_a_domain_is_a_500_that_writes_nothing() {
	with_db(|fx| async move {
		let (org, user) = fx.new_org_with_owner("smtp_empty").await;
		let state = &fx.state;
		let id = insert_provider(&fx, &org, "smtp.example.com").await;
		for body in [
			UpdateBody::default(),
			UpdateBody {
				domain: Some(format!("{}-only.example", fx.tag.replace('_', "-"))),
				..UpdateBody::default()
			},
		] {
			let error = update(state, &org, &user, &id, body).await.unwrap_err();
			assert_eq!(error.status, 500);
			assert_eq!(error.body.message, "Internal server error");
		}
		let relayed: i64 =
			sqlx::query_scalar("SELECT count(*) FROM domain WHERE smtp_provider_id = $1")
				.bind(&id)
				.fetch_one(&state.db)
				.await
				.unwrap();
		assert_eq!(relayed, 0);
		// An unknown provider is still a 404 first.
		let error = update(state, &org, &user, "smtp_missing", UpdateBody::default())
			.await
			.unwrap_err();
		assert_eq!(error.status, 404);
	})
	.await;
}

#[tokio::test]
async fn update_attach_and_delete() {
	with_db(|fx| async move {
		let (org, user) = fx.new_org_with_owner("smtp_a").await;
		let state = &fx.state;
		let id = insert_provider(&fx, &org, "smtp.example.com").await;
		let domain = format!("{}-relay.example", fx.tag.replace('_', "-"));

		// A rename (no connection change) keeps the status and attaches a
		// sending domain.
		let renamed = update(
			state,
			&org,
			&user,
			&id,
			UpdateBody {
				name: Some("  Renamed  ".into()),
				domain: Some(domain.clone()),
				..UpdateBody::default()
			},
		)
		.await
		.unwrap();
		assert_eq!(renamed.name, "Renamed");
		assert_eq!(renamed.status, "unverified");
		assert_eq!(renamed.domains.len(), 1);
		assert_eq!(renamed.domains[0].domain, domain);
		assert!(renamed.has_password);

		// Mark it tested, then a connection change resets the status.
		db::record_test_result(&state.db, &id, Some("535 auth failed"))
			.await
			.unwrap();
		let failing = find_org_smtp_provider(&state.db, &org, &id).await.unwrap();
		assert_eq!(failing.status, "failing");
		assert!(failing.last_tested_at.is_some());
		let changed = update(
			state,
			&org,
			&user,
			&id,
			UpdateBody {
				port: Some(super::models::JsNumber(2525.0)),
				..UpdateBody::default()
			},
		)
		.await
		.unwrap();
		assert_eq!(
			(changed.port, changed.status.as_str()),
			(2525, "unverified")
		);
		assert_eq!(changed.last_error, None);

		// Another organization cannot see it.
		let (other, other_user) = fx.new_org_with_owner("smtp_b").await;
		let error = update(state, &other, &other_user, &id, UpdateBody::default())
			.await
			.unwrap_err();
		assert_eq!(error.status, 404);
		assert_eq!(error.body.message, "SMTP provider not found");
		assert_eq!(
			test_provider(state, &other, &id, None, None)
				.await
				.unwrap_err()
				.status,
			404
		);

		// Delete: the relay-only domain goes with it.
		let deleted = delete(state, &org, &id).await.unwrap();
		assert_eq!(
			serde_json::to_value(&deleted).unwrap(),
			json!({ "object": "smtp_provider", "id": id, "deleted": true })
		);
		let gone: Option<chrono::NaiveDateTime> = sqlx::query_scalar(
			"SELECT deleted_at FROM domain WHERE lower(domain) = $1 AND organization_id = $2",
		)
		.bind(&domain)
		.bind(&org)
		.fetch_one(&state.db)
		.await
		.unwrap();
		assert!(gone.is_some());
		assert_eq!(delete(state, &org, &id).await.unwrap_err().status, 404);
	})
	.await;
}

#[tokio::test]
async fn quota_without_a_plan_is_zero() {
	if is_self_hosted() {
		return;
	}
	with_db(|fx| async move {
		let (org, _) = fx.new_org_with_owner("smtp_q").await;
		assert_eq!(
			get_smtp_provider_limit(&fx.state.db, &org).await.unwrap(),
			Some(0)
		);
		let mut tx = fx.state.db.begin().await.unwrap();
		let error = assert_smtp_provider_quota(&mut tx, &org).await.unwrap_err();
		assert_eq!(error.status, 402);
		assert_eq!(
			error.body.why.as_deref(),
			Some("Your plan does not include bring-your-own SMTP.")
		);
	})
	.await;
}

async fn relay(app: axum::Router, secret: Option<&str>, provider_id: &str) -> (StatusCode, Value) {
	let mut request = Request::post("/api/domain/v1/smtp-relay")
		.header("content-type", "application/json")
		.header("user-agent", "be-domain-tests/1.0");
	if let Some(secret) = secret {
		request = request.header("x-internal-secret", secret);
	}
	let response = app
		.oneshot(
			request
				.body(Body::from(json!({ "providerId": provider_id }).to_string()))
				.unwrap(),
		)
		.await
		.unwrap();
	let status = response.status();
	let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
	(
		status,
		serde_json::from_slice(&bytes).unwrap_or(Value::Null),
	)
}

#[tokio::test]
async fn smtp_relay_needs_the_internal_secret() {
	with_db(|fx| async move {
		let (org, _) = fx.new_org_with_owner("smtp_r").await;
		let id = insert_provider(&fx, &org, "127.0.0.1").await;

		let (status, body) = relay(router(test_state()), None, &id).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
		assert_eq!(body["why"], "Internal secret required");

		let (status, body) = relay(router(test_state()), Some("wrong"), &id).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

		let (status, body) = relay(
			router(test_state()),
			Some("test-internal-secret"),
			"smtp_missing",
		)
		.await;
		assert_eq!(status, StatusCode::NOT_FOUND);
		assert_eq!(body["message"], "SMTP provider not found");

		if !is_self_hosted() {
			// Loopback relays are refused on hosted Reloop.
			let (status, body) =
				relay(router(test_state()), Some("test-internal-secret"), &id).await;
			assert_eq!(status, StatusCode::BAD_REQUEST);
			assert_eq!(body["message"], "SMTP host not allowed");
		}
	})
	.await;
}
