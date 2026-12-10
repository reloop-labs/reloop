//! `GET /v1/list`, `GET /v1/{log_id}` and the contact history, against the
//! local Postgres.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::support::{NewActivity, NewEmail, at, with_fixture};

#[tokio::test]
async fn list_filters_counts_and_paginates_within_the_organization() {
	with_fixture(|fx| async move {
		let first = fx
			.activity(NewActivity {
				event: "domain.created",
				metadata: json!({"domain": "a.example"}),
				created_at: at("2025-02-01T10:00:00.123456Z"),
				actor_id: Some(&fx.user),
				..Default::default()
			})
			.await;
		let second = fx
			.activity(NewActivity {
				event: "email.failed",
				level: "error",
				status_code: Some(502),
				metadata: Value::Null,
				created_at: at("2025-02-02T10:00:00Z"),
				actor_type: "",
				service: "mail",
				..Default::default()
			})
			.await;
		let third = fx
			.activity(NewActivity {
				event: "api_key.created",
				status_code: Some(201),
				created_at: at("2025-02-03T10:00:00Z"),
				..Default::default()
			})
			.await;
		fx.activity(NewActivity {
			org: Some(&fx.other_org),
			event: "domain.created",
			..Default::default()
		})
		.await;

		let reply = fx.get("/v1/list?limit=2").await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		let body = reply.body;
		assert_eq!(body["count"], 3);
		assert_eq!(body["hasMore"], true);
		assert_eq!(
			body["stats"],
			json!({"debug": 0, "info": 2, "warn": 0, "error": 1, "fatal": 0})
		);
		let ids: Vec<&str> = body["logs"]
			.as_array()
			.unwrap()
			.iter()
			.map(|log| log["uuid"].as_str().unwrap())
			.collect();
		assert_eq!(ids, [third.as_str(), second.as_str()]);
		let failed = &body["logs"][1];
		assert_eq!(failed["metadata"], json!({}));
		assert_eq!(failed["actor_type"], Value::Null);
		assert_eq!(failed["status_code"], 502);
		assert_eq!(failed["created_at"], "2025-02-02T10:00:00.000Z");

		let cursor = body["nextCursor"].as_str().unwrap();
		let next = fx
			.get(&format!("/v1/list?limit=2&cursor={cursor}"))
			.await
			.body;
		assert_eq!(next["hasMore"], false);
		assert_eq!(next["nextCursor"], Value::Null);
		assert_eq!(next["logs"][0]["uuid"], first.as_str());
		assert_eq!(next["logs"][0]["created_at"], "2025-02-01T10:00:00.123Z");
		// Offset pagination gives the same page.
		let page_two = fx.get("/v1/list?limit=2&page=2").await.body;
		assert_eq!(page_two["logs"], next["logs"]);

		for (query, expected) in [
			("level=error", vec![second.as_str()]),
			("status_code=errors", vec![second.as_str()]),
			(
				"status_code=successes",
				vec![third.as_str(), first.as_str()],
			),
			("status_code=201,nope", vec![third.as_str()]),
			("event=CREATED", vec![third.as_str(), first.as_str()]),
			("search=a.example", vec![first.as_str()]),
			("service=mail", vec![second.as_str()]),
			(
				"start_date=2025-02-02T00:00:00Z&end_date=2025-02-02T23:59:59%2B00:00",
				vec![second.as_str()],
			),
			(
				"organization_id=ignored",
				vec![third.as_str(), second.as_str(), first.as_str()],
			),
		] {
			let body = fx.get(&format!("/v1/list?{query}")).await.body;
			let ids: Vec<&str> = body["logs"]
				.as_array()
				.unwrap()
				.iter()
				.map(|log| log["uuid"].as_str().unwrap())
				.collect();
			assert_eq!(ids, expected, "{query}");
			assert_eq!(body["count"], expected.len(), "{query}");
		}
	})
	.await;
}

#[tokio::test]
async fn get_log_is_scoped_and_enriches_the_email() {
	with_fixture(|fx| async move {
		let email_id = fx.email(NewEmail::default()).await;
		let log_id = fx
			.activity(NewActivity {
				event: "email.sent",
				status_code: Some(0),
				metadata: json!({"emailId": "", "email_log_id": email_id}),
				..Default::default()
			})
			.await;
		let other = fx
			.activity(NewActivity {
				org: Some(&fx.other_org),
				..Default::default()
			})
			.await;

		let reply = fx.get(&format!("/v1/{log_id}")).await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		assert_eq!(reply.body["uuid"], log_id.as_str());
		// `statusCode || null`
		assert_eq!(reply.body["status_code"], Value::Null);
		if fx.has_request_capture().await {
			let email = &reply.body["email"];
			assert_eq!(email["id"], email_id.as_str());
			// The embedded email keeps every column (its schema was `t.Any`).
			assert_eq!(email["priority"], "normal");
			assert_eq!(email["tags"], json!([]));
			assert_eq!(email["events"], json!([]));
		}

		let missing = fx.get(&format!("/v1/{other}")).await;
		assert_eq!(missing.status, StatusCode::NOT_FOUND);
		assert_eq!(missing.body["message"], "Log not found");
		assert_eq!(
			missing.body["why"],
			format!("No log entry with ID \"{other}\" was found.")
		);
	})
	.await;
}

#[tokio::test]
async fn contact_history_shapes_audit_rows() {
	with_fixture(|fx| async move {
		let contact = format!("ct_{}", fx.org);
		fx.activity(NewActivity {
			event: "contact.updated",
			resource_type: "contact",
			resource_id: Some(&contact),
			actor_id: Some(&fx.user),
			action: "",
			request_body: json!({"firstName": "Grace", "status": "blocked"}),
			created_at: at("2025-03-01T00:00:00Z"),
			..Default::default()
		})
		.await;
		fx.activity(NewActivity {
			event: "contact.added_to_group",
			resource_type: "contact",
			resource_id: Some(&contact),
			actor_type: "api_key",
			actor_id: Some(&fx.key_id),
			action: "added_to_group",
			metadata: json!({"groupName": "VIP"}),
			created_at: at("2025-03-02T00:00:00Z"),
			..Default::default()
		})
		.await;
		fx.activity(NewActivity {
			event: "contact.deleted",
			resource_type: "contact",
			resource_id: Some(&contact),
			actor_type: "system",
			action: "deleted",
			created_at: at("2025-03-03T00:00:00Z"),
			..Default::default()
		})
		.await;
		// Not shown: other levels, contacts and organizations.
		for (org, level, resource) in [
			(fx.org.as_str(), "error", contact.as_str()),
			(fx.org.as_str(), "info", "ct_other"),
			(fx.other_org.as_str(), "info", contact.as_str()),
		] {
			fx.activity(NewActivity {
				org: Some(org),
				level,
				resource_type: "contact",
				resource_id: Some(resource),
				..Default::default()
			})
			.await;
		}

		let body = fx
			.get(&format!("/v1/contacts/{contact}/history?limit=2"))
			.await
			.body;
		assert_eq!(body["object"], "contact_history");
		assert_eq!(body["total"], 3);
		assert_eq!(body["hasMore"], true);
		let deleted = &body["data"][0];
		assert_eq!(deleted["title"], "Contact deleted");
		assert_eq!(deleted["actorName"], "System");
		assert_eq!(deleted["changes"], Value::Null);
		let grouped = &body["data"][1];
		assert_eq!(grouped["actorName"], "Logs test");
		assert_eq!(grouped["summary"], "Group");
		assert_eq!(
			grouped["changes"],
			json!([{"field": "group", "from": null, "to": "VIP", "label": "Group"}])
		);

		let cursor = body["nextCursor"].as_str().unwrap();
		let next = fx
			.get(&format!(
				"/v1/contacts/{contact}/history?limit=2&cursor={cursor}"
			))
			.await
			.body;
		let updated = &next["data"][0];
		assert_eq!(updated["action"], "updated");
		assert_eq!(updated["title"], "Contact updated");
		assert_eq!(updated["actorName"], "Test User");
		assert_eq!(updated["actorImage"], Value::Null);
		assert_eq!(updated["summary"], "First name, Status");
		assert_eq!(updated["createdAt"], "2025-03-01T00:00:00.000Z");
		assert_eq!(next["hasMore"], false);
	})
	.await;
}

#[tokio::test]
async fn searches_are_literal_and_deep_pages_point_at_the_cursor() {
	with_fixture(|fx| async move {
		let percent = fx
			.activity(NewActivity {
				event: "discount.100%",
				..Default::default()
			})
			.await;
		// Would match `100%` and `a_b` if they were wildcards.
		fx.activity(NewActivity {
			event: "discount.1000",
			metadata: json!({"note": "axb"}),
			..Default::default()
		})
		.await;
		let underscore = fx
			.activity(NewActivity {
				event: "plain",
				metadata: json!({"note": "a_b"}),
				..Default::default()
			})
			.await;

		let uuids = |body: &Value| -> Vec<String> {
			body["logs"]
				.as_array()
				.unwrap()
				.iter()
				.map(|log| log["uuid"].as_str().unwrap().to_string())
				.collect()
		};
		// `%` and `_` match themselves, not "anything".
		let reply = fx.get("/v1/list?event=100%25").await;
		assert_eq!(uuids(&reply.body), std::slice::from_ref(&percent));
		let reply = fx.get("/v1/list?search=plain").await;
		assert_eq!(uuids(&reply.body), std::slice::from_ref(&underscore));
		let reply = fx.get("/v1/list?search=a_b").await;
		assert_eq!(uuids(&reply.body), std::slice::from_ref(&underscore));

		// S6b: offset pages stop at 10,000 rows; the cursor does not.
		for path in [
			"/v1/list?page=101&limit=100",
			"/v1/emails?page=1001&limit=10",
			"/v1/emails/contact-activity?email=a@b.c&page=201&limit=50",
			"/v1/contacts/ct_1/history?page=201&limit=50",
		] {
			let reply = fx.get(path).await;
			assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{path}");
			assert_eq!(reply.body["message"], "Page is too deep");
			assert!(reply.body["fix"].as_str().unwrap().contains("cursor"));
		}
		assert_eq!(
			fx.get("/v1/list?page=100&limit=100").await.status,
			StatusCode::OK
		);
	})
	.await;
}
