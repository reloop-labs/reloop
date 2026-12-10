//! `POST /v1/onboarding/dashboard` against the local Postgres.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::support::{
	Fixture, NewActivity, NewEmail, call, call_as, delete_organization, insert_organization,
	with_fixture,
};
use crate::routes::logs::onboarding_dashboard::test_subject;

const PATH: &str = "/v1/onboarding/dashboard";

/// The fixture's own domain stands in for `ONBOARDING_TEST_DOMAIN`: it has a
/// `domain` row, which the fallback insert needs.
fn onboarding_app(fx: &Fixture) -> axum::Router {
	let domain = fx.domain.clone();
	fx.app_with(|config| config.onboarding_test_domain = Some(domain))
}

fn body(fx: &Fixture) -> String {
	json!({"apiKey": format!("  {}  ", fx.key)}).to_string()
}

fn not_found(fx: &Fixture) -> Value {
	json!({"object": "onboarding.dashboard", "updated": false, "reason": "email_log_not_found",
		"organizationId": fx.org, "apikeyId": fx.key_id, "count": 0, "ids": []})
}

async fn owner(fx: &Fixture, email_log_id: &str) -> (String, Option<String>) {
	sqlx::query_as("SELECT organization_id, apikey_id FROM email_log WHERE id = $1")
		.bind(email_log_id)
		.fetch_one(&fx.state.db)
		.await
		.unwrap()
}

#[tokio::test]
async fn claims_platform_onboarding_emails_for_the_key_workspace() {
	with_fixture(|fx| async move {
		let app = onboarding_app(&fx);
		let subject = test_subject(&fx.state.config.app_name);
		let upper = fx.user_email.to_uppercase();
		let platform_from = format!("Reloop <ONBOARDING@{}>", fx.domain.to_uppercase());
		let bare_from = format!("onboarding@{}", fx.domain);

		// Logged under the platform organization, which the user is not in.
		let logged = fx
			.email(NewEmail {
				org: Some(&fx.other_org),
				from: &platform_from,
				to: vec![&upper],
				subject: &subject,
				..Default::default()
			})
			.await;
		fx.activity(NewActivity {
			org: Some(&fx.other_org),
			event: "email.sent",
			resource_type: "email",
			resource_id: Some(&logged),
			..Default::default()
		})
		.await;
		// An older send without an activity row: one is written for it.
		let legacy = fx
			.email(NewEmail {
				org: Some(&fx.other_org),
				from: &bare_from,
				to: vec![&fx.user_email],
				subject: "Hello World!",
				created_at: chrono::Utc::now().naive_utc() - chrono::Duration::minutes(1),
				..Default::default()
			})
			.await;

		let reply = call(&app, "POST", PATH, Some(&fx.key), Some(&body(&fx))).await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		assert_eq!(
			reply.body,
			json!({"object": "onboarding.dashboard", "updated": true, "organizationId": fx.org,
				"apikeyId": fx.key_id, "count": 2, "ids": [logged, legacy]})
		);
		for id in [&logged, &legacy] {
			assert_eq!(
				owner(&fx, id).await,
				(fx.org.clone(), Some(fx.key_id.clone()))
			);
		}
		let activity: Vec<(String, String, Option<String>)> = sqlx::query_as(
			"SELECT organization_id, actor_type, actor_id FROM activity_log WHERE resource_id = ANY($1)",
		)
		.bind([&logged, &legacy])
		.fetch_all(&fx.state.db)
		.await
		.unwrap();
		assert_eq!(activity.len(), 2, "{activity:?}");
		for row in &activity {
			assert_eq!(
				row,
				&(
					fx.org.clone(),
					"api_key".to_string(),
					Some(fx.key_id.clone())
				)
			);
		}

		// Running it again keeps the same attribution.
		let again = call(&app, "POST", PATH, Some(&fx.key), Some(&body(&fx))).await;
		assert_eq!(again.body["count"], 2);
	})
	.await;
}

/// The S1 attack: another organization's "Hello World!" (or a copy of the
/// new subject) sent to the caller's address must stay where it is, with
/// its body and activity.
#[tokio::test]
async fn never_claims_another_organizations_email_to_the_caller() {
	with_fixture(|fx| async move {
		let app = onboarding_app(&fx);
		let other_domain = format!("other.{}", fx.domain);
		let mut victims = Vec::new();
		for (from, subject) in [
			(format!("hello@{other_domain}"), "Hello World!".to_string()),
			(
				format!("Onboarding <onboarding@{other_domain}>"),
				test_subject(&fx.state.config.app_name),
			),
			// The platform address in the display name only.
			(
				format!("\"onboarding@{}\" <news@{other_domain}>", fx.domain),
				"Hello World!".to_string(),
			),
		] {
			let id = fx
				.email(NewEmail {
					org: Some(&fx.other_org),
					from: &from,
					to: vec![&fx.user_email],
					subject: &subject,
					..Default::default()
				})
				.await;
			fx.activity(NewActivity {
				org: Some(&fx.other_org),
				event: "email.sent",
				resource_type: "email",
				resource_id: Some(&id),
				..Default::default()
			})
			.await;
			victims.push(id);
		}

		let reply = call(&app, "POST", PATH, Some(&fx.key), Some(&body(&fx))).await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		// Nothing claimed; the fallback logs a fresh email in the caller's org.
		let ids: Vec<String> = serde_json::from_value(reply.body["ids"].clone()).unwrap();
		assert_eq!(ids.len(), 1);
		assert!(!victims.contains(&ids[0]));
		for id in &victims {
			assert_eq!(owner(&fx, id).await.0, fx.other_org, "{id}");
		}
		let moved: i64 = sqlx::query_scalar(
			"SELECT count(*) FROM activity_log WHERE resource_id = ANY($1) AND organization_id <> $2",
		)
		.bind(&victims)
		.bind(&fx.other_org)
		.fetch_one(&fx.state.db)
		.await
		.unwrap();
		assert_eq!(moved, 0);
	})
	.await;
}

/// Claiming an email moves its activity rows from the organization it was
/// claimed from, and no other organization's rows that mention it.
#[tokio::test]
async fn activity_rows_of_other_organizations_are_untouched() {
	with_fixture(|fx| async move {
		let app = onboarding_app(&fx);
		let bystander = format!("org_rs_logs_bystander_{}", cuid2::create_id());
		insert_organization(&fx.state.db, &bystander).await;
		let outcome = tokio::spawn({
			let fx = fx.clone();
			let bystander = bystander.clone();
			async move {
				let email = fx
					.email(NewEmail {
						org: Some(&fx.other_org),
						from: &format!("onboarding@{}", fx.domain),
						to: vec![&fx.user_email],
						subject: "Hello World!",
						..Default::default()
					})
					.await;
				let platform_row = fx
					.activity(NewActivity {
						org: Some(&fx.other_org),
						event: "email.sent",
						resource_id: Some(&email),
						..Default::default()
					})
					.await;
				// Rows elsewhere that point at the email by id or metadata.
				let mut elsewhere = Vec::new();
				for metadata in [json!({"email_log_id": email}), json!({"id": email})] {
					elsewhere.push(
						fx.activity(NewActivity {
							org: Some(&bystander),
							event: "contact.updated",
							metadata,
							..Default::default()
						})
						.await,
					);
				}
				let reply = call(&app, "POST", PATH, Some(&fx.key), Some(&body(&fx))).await;
				assert_eq!(reply.body["ids"], json!([email]));

				let org_of = |id: String| {
					let db = fx.state.db.clone();
					async move {
						sqlx::query_scalar::<_, String>(
							"SELECT organization_id FROM activity_log WHERE id = $1",
						)
						.bind(id)
						.fetch_one(&db)
						.await
						.unwrap()
					}
				};
				assert_eq!(org_of(platform_row).await, fx.org);
				for id in elsewhere {
					assert_eq!(org_of(id).await, bystander);
				}
			}
		})
		.await;
		delete_organization(&fx.state.db, &bystander).await;
		if let Err(error) = outcome {
			std::panic::resume_unwind(error.into_panic());
		}
	})
	.await;
}

#[tokio::test]
async fn without_an_onboarding_domain_nothing_is_claimed() {
	with_fixture(|fx| async move {
		let app = fx.app_with(|config| config.onboarding_test_domain = None);
		let email = fx
			.email(NewEmail {
				org: Some(&fx.other_org),
				from: &format!("onboarding@{}", fx.domain),
				to: vec![&fx.user_email],
				subject: "Hello World!",
				..Default::default()
			})
			.await;
		let reply = call(&app, "POST", PATH, Some(&fx.key), Some(&body(&fx))).await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		assert_eq!(reply.body, not_found(&fx));
		assert_eq!(owner(&fx, &email).await.0, fx.other_org);
	})
	.await;
}

#[tokio::test]
async fn accepts_form_and_multipart_bodies_like_elysia() {
	with_fixture(|fx| async move {
		let app = fx.app_with(|config| config.onboarding_test_domain = None);
		let multipart = format!(
			"--b0undary\r\nContent-Disposition: form-data; name=\"apiKey\"\r\n\r\n{}\r\n--b0undary--\r\n",
			fx.key
		);
		for (content_type, body) in [
			(
				Some("application/x-www-form-urlencoded"),
				format!("apiKey={}", fx.key),
			),
			(Some("multipart/form-data; boundary=b0undary"), multipart),
			(None, json!({"apiKey": fx.key}).to_string()),
		] {
			let reply = call_as(&app, "POST", PATH, Some(&fx.key), content_type, &body).await;
			assert_eq!(
				reply.status,
				StatusCode::OK,
				"{content_type:?}: {}",
				reply.body
			);
			assert_eq!(reply.body, not_found(&fx), "{content_type:?}");
		}
		let missing = call_as(
			&app,
			"POST",
			PATH,
			Some(&fx.key),
			Some("application/x-www-form-urlencoded"),
			"other=1",
		)
		.await;
		assert_eq!(missing.status, StatusCode::UNPROCESSABLE_ENTITY);
	})
	.await;
}

#[tokio::test]
async fn rejects_bad_keys_and_bodies() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let post = |body: &'static str| {
			let app = app.clone();
			let key = fx.key.clone();
			async move { call(&app, "POST", PATH, Some(&key), Some(body)).await }
		};
		let invalid = post(r#"{"apiKey":"rl_prod_not_a_real_key_xxxxxxxxxxxxx"}"#).await;
		assert_eq!(invalid.status, StatusCode::UNAUTHORIZED);
		assert_eq!(invalid.body["message"], "Invalid API key");
		assert_eq!(invalid.body["code"], "unauthorized");
		for body in ["{}", r#"{"apiKey":""}"#, r#"{"apiKey":1}"#, "[]"] {
			assert_eq!(
				post(body).await.status,
				StatusCode::UNPROCESSABLE_ENTITY,
				"{body}"
			);
		}
		assert_eq!(post("{not json").await.status, StatusCode::BAD_REQUEST);
	})
	.await;
}
