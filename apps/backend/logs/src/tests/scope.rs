//! Restricted API keys (S2): email reads only see the key's senders, and
//! organization-wide endpoints refuse the key. Unrestricted keys see all.

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Postgres, QueryBuilder};

use super::support::{Fixture, NewActivity, NewEmail, call, with_fixture};
use crate::scope::EmailScope;

fn ids(body: &Value) -> Vec<String> {
	let mut ids: Vec<String> = body["data"]
		.as_array()
		.unwrap()
		.iter()
		.map(|row| row["id"].as_str().unwrap().to_string())
		.collect();
	ids.sort();
	ids
}

/// One email from an allowed sender (in `Name <address>` form) and one
/// from another address on the same domain, both to `ann@`, both opened.
async fn two_senders(fx: &Fixture) -> (String, String) {
	let allowed_from = format!("Acme <Allowed@{}>", fx.domain);
	let other_from = format!("other@{}", fx.domain);
	let mut out = Vec::new();
	for from in [&allowed_from, &other_from] {
		let id = fx
			.email(NewEmail {
				from,
				to: vec!["ann@example.test"],
				..Default::default()
			})
			.await;
		fx.event(&id, "opened", json!({}), chrono::Utc::now().naive_utc())
			.await;
		out.push(id);
	}
	(out.remove(0), out.remove(0))
}

#[tokio::test]
async fn restricted_keys_only_read_their_senders_emails() {
	with_fixture(|fx| async move {
		let (allowed, other) = two_senders(&fx).await;
		let allowed_log = fx
			.activity(NewActivity {
				metadata: json!({"email_id": allowed}),
				..Default::default()
			})
			.await;
		let other_log = fx
			.activity(NewActivity {
				metadata: json!({"email_id": other}),
				..Default::default()
			})
			.await;

		// Unrestricted: both, as before.
		let all = fx.get("/v1/emails").await;
		assert_eq!(all.body["total"], 2, "{}", all.body);

		fx.restrict_key(Some(&format!("allowed@{}", fx.domain)))
			.await;

		let list = fx.get("/v1/emails").await;
		assert_eq!(list.status, StatusCode::OK, "{}", list.body);
		assert_eq!(ids(&list.body), std::slice::from_ref(&allowed));
		assert_eq!(list.body["total"], 1);

		assert_eq!(
			fx.get(&format!("/v1/emails/{allowed}")).await.status,
			StatusCode::OK
		);
		let hidden = fx.get(&format!("/v1/emails/{other}")).await;
		assert_eq!(hidden.status, StatusCode::NOT_FOUND);
		assert_eq!(hidden.body["message"], "Email log not found");

		let stats = fx.get("/v1/emails/stats").await;
		assert_eq!(stats.body["sent"], json!([1]), "{}", stats.body);
		assert_eq!(stats.body["opened"], json!([1]));

		let engagement = fx.get("/v1/engagement").await;
		assert_eq!(engagement.body["totals"]["opens"], 1, "{}", engagement.body);

		let activity = fx
			.get("/v1/emails/contact-activity?email=ann@example.test")
			.await;
		assert_eq!(ids(&activity.body), std::slice::from_ref(&allowed));
		assert_eq!(activity.body["total"], 1);
		assert_eq!(activity.body["stats"]["total"], 1);

		// The log itself is readable; only an allowed email is attached.
		if fx.has_request_capture().await {
			let enriched = fx.get(&format!("/v1/{allowed_log}")).await;
			assert_eq!(enriched.body["email"]["id"], allowed.as_str());
		}
		let bare = fx.get(&format!("/v1/{other_log}")).await;
		assert_eq!(bare.status, StatusCode::OK);
		assert!(bare.body.get("email").is_none(), "{}", bare.body);
	})
	.await;
}

#[tokio::test]
async fn a_whole_domain_scope_covers_every_address_on_it() {
	with_fixture(|fx| async move {
		let (allowed, other) = two_senders(&fx).await;
		let elsewhere = fx
			.email(NewEmail {
				from: "someone@not-in-scope.test",
				..Default::default()
			})
			.await;
		fx.restrict_key(None).await;
		let list = fx.get("/v1/emails").await;
		let mut expected = vec![allowed, other];
		expected.sort();
		assert_eq!(ids(&list.body), expected);
		assert!(!ids(&list.body).contains(&elsewhere));
	})
	.await;
}

#[tokio::test]
async fn restricted_keys_are_refused_organization_wide_endpoints() {
	with_fixture(|fx| async move {
		fx.restrict_key(None).await;
		let app = fx.app();
		for (method, path, body) in [
			("GET", "/v1/list".to_string(), None),
			("GET", "/v1/contacts/ct_1/history".to_string(), None),
			(
				"POST",
				"/v1/onboarding/dashboard".to_string(),
				Some(json!({"apiKey": fx.key}).to_string()),
			),
		] {
			let reply = call(&app, method, &path, Some(&fx.key), body.as_deref()).await;
			assert_eq!(
				reply.status,
				StatusCode::FORBIDDEN,
				"{path}: {}",
				reply.body
			);
			assert_eq!(reply.body["message"], "API key is restricted");
			assert!(
				reply.body["why"]
					.as_str()
					.unwrap()
					.contains("whole organization")
			);
			assert!(reply.body["fix"].is_string());
		}
	})
	.await;
}

/// The SQL filter and its Rust reference agree, in Postgres.
#[tokio::test]
async fn sql_filter_matches_the_reference() {
	with_fixture(|fx| async move {
		let scope = EmailScope::Senders {
			domains: vec!["acme.test".into()],
			addresses: vec!["billing@other.test".into()],
		};
		let senders = [
			"hello@acme.test",
			"Acme <HELLO@ACME.TEST>",
			" billing@other.test ",
			"support@other.test",
			"hello@sub.acme.test",
			"\"hello@acme.test\" <evil@evil.test>",
			"acme.test",
			"@acme.test",
			"x@",
		];
		let mut qb: QueryBuilder<Postgres> =
			QueryBuilder::new("SELECT email_log.from_email FROM unnest(");
		qb.push_bind(senders.to_vec())
			.push("::text[]) AS email_log(from_email) WHERE true");
		scope.push_filter(&mut qb, "email_log.from_email");
		let mut visible: Vec<String> = qb
			.build_query_scalar()
			.fetch_all(&fx.state.db)
			.await
			.unwrap();
		visible.sort();
		let mut expected: Vec<String> = senders
			.iter()
			.filter(|from| scope.allows_sender(from))
			.map(|from| from.to_string())
			.collect();
		expected.sort();
		assert_eq!(visible, expected);
		assert_eq!(expected.len(), 3);
	})
	.await;
}
