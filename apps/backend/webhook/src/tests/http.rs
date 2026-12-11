//! The HTTP contract end to end against local Postgres and Redis.

use axum::http::StatusCode;
use futures_util::StreamExt;
use serde_json::{Value, json};

use super::support::{Auth, call, with_fixture, with_fixture_on};
use crate::config::MASKED_WEBHOOK_SECRET;

#[tokio::test]
async fn requests_without_credentials_are_401() {
	with_fixture(|fx| async move {
		for (method, path) in [
			("GET", "/v1"),
			("POST", "/v1"),
			("GET", "/v1/wh_x/secret"),
			("POST", "/deliveries/whde_x/retry"),
		] {
			let reply = call(&fx.app(), method, path, Auth::None, None).await;
			assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{method} {path}");
		}
	})
	.await;
}

#[tokio::test]
async fn lifecycle_masks_secrets_and_scopes_to_the_organization() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let owner = Auth::Cookie(&fx.owner_cookie);
		let member = Auth::Cookie(&fx.member_cookie);

		// Create: the only plain response with the plaintext secret.
		let reply = call(
			&app,
			"POST",
			// `serve` trims the trailing slash before routing; oneshot does not.
			"/v1",
			member,
			Some(json!({"description": "Orders", "url": "https://example.com/hooks", "events": ["email.sent", "email.delivered"]})),
		)
		.await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		assert_eq!(reply.headers["cache-control"], "no-store");
		let created = reply.body;
		let id = created["id"].as_str().unwrap().to_string();
		let secret = created["secret"].as_str().unwrap().to_string();
		assert!(id.starts_with("wh_"));
		assert!(secret.starts_with("whsec_") && secret.len() == 70);
		assert_eq!(created["events"], json!(["email.sent", "email.delivered"]));
		assert_eq!(created["maxRetries"], 7);
		assert_eq!(created["customHeaders"], Value::Null);
		assert_eq!(created["createdBy"]["id"], fx.member.as_str());
		assert!(created.get("healthSeries").is_none());
		let keys: Vec<&str> = created.as_object().unwrap().keys().map(String::as_str).collect();
		assert_eq!(
			keys,
			vec![
				"id", "name", "url", "secret", "status", "customHeaders", "rateLimitEnabled",
				"maxRequestsPerMinute", "maxRetries", "retryBackoffMultiplier", "filteringOptions",
				"lastTriggeredAt", "successCount", "failureCount", "consecutiveFailures", "events",
				"createdBy", "createdAt", "updatedAt",
			]
		);

		// Stored encrypted.
		let stored: String = sqlx::query_scalar("SELECT secret FROM webhook WHERE id = $1")
			.bind(&id)
			.fetch_one(&fx.state.db)
			.await
			.unwrap();
		assert!(stored.starts_with("enc:"));

		// Get and list mask it, for everyone.
		for auth in [owner, member] {
			let reply = call(&app, "GET", &format!("/v1/{id}"), auth, None).await;
			assert_eq!(reply.status, StatusCode::OK);
			assert_eq!(reply.body["secret"], MASKED_WEBHOOK_SECRET);
			assert_eq!(reply.body["events"], json!(["email.sent", "email.delivered"]));
		}
		let list = call(&app, "GET", "/v1?limit=5", member, None).await;
		assert_eq!(list.status, StatusCode::OK);
		assert_eq!(list.body["total"], 1);
		assert_eq!(list.body["page"], 1);
		assert_eq!(list.body["limit"], 5);
		assert_eq!(list.body["hasMore"], false);
		assert_eq!(list.body["nextCursor"], Value::Null);
		let item = &list.body["webhooks"][0];
		assert_eq!(item["secret"], MASKED_WEBHOOK_SECRET);
		assert_eq!(item["healthSeries"], json!([0, 0, 0, 0, 0, 0, 0]));
		assert_eq!(item["healthFailureCount7d"], 0);

		// Other organizations see nothing.
		let outsider = Auth::Cookie(&fx.outsider_cookie);
		let reply = call(&app, "GET", &format!("/v1/{id}"), outsider, None).await;
		assert_eq!(reply.status, StatusCode::NOT_FOUND);
		assert_eq!(reply.body["message"], "Webhook not found");
		assert_eq!(
			call(&app, "GET", "/v1", outsider, None).await.body["total"],
			0
		);

		// Reveal: owner and unrestricted key only.
		for auth in [member, Auth::Key(&fx.restricted_key)] {
			let reply = call(&app, "GET", &format!("/v1/{id}/secret"), auth, None).await;
			assert_eq!(reply.status, StatusCode::FORBIDDEN);
			assert_eq!(reply.body["message"], "Not allowed");
		}
		for auth in [owner, Auth::Key(&fx.full_key)] {
			let reply = call(&app, "GET", &format!("/v1/{id}/secret"), auth, None).await;
			assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
			assert_eq!(reply.body, json!({"id": id, "secret": secret}));
			assert_eq!(reply.headers["cache-control"], "no-store");
		}

		// Rotate replaces it.
		let reply = call(&app, "POST", &format!("/v1/{id}/rotate-secret"), member, None).await;
		assert_eq!(reply.status, StatusCode::FORBIDDEN);
		let reply = call(&app, "POST", &format!("/v1/{id}/rotate-secret"), owner, None).await;
		assert_eq!(reply.status, StatusCode::OK);
		let rotated = reply.body["secret"].as_str().unwrap().to_string();
		assert_ne!(rotated, secret);
		let reply = call(&app, "GET", &format!("/v1/{id}/secret"), owner, None).await;
		assert_eq!(reply.body["secret"], rotated.as_str());

		// Update: members may change settings, not the secret.
		let reply = call(
			&app,
			"PATCH",
			&format!("/v1/{id}"),
			member,
			Some(json!({"name": "Renamed", "events": ["email.bounced"], "status": "paused",
				"customHeaders": {"X-Token": "abc"}, "maxRetries": 3, "filteringOptions": {"excludeFields": ["html"]}})),
		)
		.await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		assert_eq!(reply.body["name"], "Renamed");
		assert_eq!(reply.body["status"], "paused");
		assert_eq!(reply.body["events"], json!(["email.bounced"]));
		assert_eq!(reply.body["customHeaders"], json!({"X-Token": "abc"}));
		assert_eq!(reply.body["maxRetries"], 3);
		assert_eq!(reply.body["secret"], MASKED_WEBHOOK_SECRET);
		let reply = call(
			&app,
			"PATCH",
			&format!("/v1/{id}"),
			member,
			Some(json!({"secret": "whsec_attacker_chosen"})),
		)
		.await;
		assert_eq!(reply.status, StatusCode::FORBIDDEN);
		let reply = call(
			&app,
			"PATCH",
			&format!("/v1/{id}"),
			owner,
			Some(json!({"secret": "whsec_owner_chosen"})),
		)
		.await;
		assert_eq!(reply.status, StatusCode::OK);
		assert_eq!(reply.body["secret"], MASKED_WEBHOOK_SECRET);
		let reply = call(&app, "GET", &format!("/v1/{id}/secret"), owner, None).await;
		assert_eq!(reply.body["secret"], "whsec_owner_chosen");

		// Name conflicts.
		let other = fx.create_webhook("https://example.com/other").await;
		let reply = call(
			&app,
			"PATCH",
			&format!("/v1/{}", other["id"].as_str().unwrap()),
			member,
			Some(json!({"description": "Renamed"})),
		)
		.await;
		assert_eq!(reply.status, StatusCode::CONFLICT);
		assert_eq!(reply.body["message"], "Webhook name already exists");

		// Delete, then it is gone.
		let reply = call(&app, "DELETE", &format!("/v1/{id}"), member, None).await;
		assert_eq!(reply.status, StatusCode::OK);
		assert_eq!(reply.body, json!({"id": id, "message": "Webhook deleted successfully"}));
		for (method, path) in [
			("GET", format!("/v1/{id}")),
			("DELETE", format!("/v1/{id}")),
			("GET", format!("/v1/{id}/secret")),
			("POST", format!("/v1/{id}/rotate-secret")),
		] {
			let reply = call(&app, method, &path, owner, None).await;
			assert_eq!(reply.status, StatusCode::NOT_FOUND, "{method} {path}");
		}
		let reply = call(&app, "PATCH", &format!("/v1/{id}"), owner, Some(json!({"name": "x"}))).await;
		assert_eq!(reply.status, StatusCode::NOT_FOUND);
	})
	.await;
}

#[tokio::test]
async fn writes_validate_urls_events_and_sizes() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let owner = Auth::Cookie(&fx.owner_cookie);
		for url in [
			"https://169.254.169.254/latest/meta-data",
			"https://[::ffff:7f00:1]/",
			"http://example.com/hook",
			"https://localhost/",
			"https://example.com:6379/",
		] {
			let reply = call(
				&app,
				"POST",
				"/v1",
				owner,
				Some(json!({"description": "d", "url": url, "events": ["email.sent"]})),
			)
			.await;
			assert_eq!(
				reply.status,
				StatusCode::BAD_REQUEST,
				"{url}: {}",
				reply.body
			);
			assert_eq!(reply.body["message"], "Invalid webhook URL format");
		}
		let reply = call(
			&app,
			"POST",
			"/v1",
			owner,
			Some(
				json!({"description": "d", "url": "https://example.com", "events": ["domain.list"]}),
			),
		)
		.await;
		assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
		assert_eq!(reply.body["errors"][0]["path"], "/events/0");
		let reply = call(&app, "POST", "/v1", owner, None).await;
		assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);

		let hook = fx.create_webhook("https://example.com/h").await;
		let id = hook["id"].as_str().unwrap();
		let reply = call(
			&app,
			"PATCH",
			&format!("/v1/{id}"),
			owner,
			Some(json!({"url": "https://10.0.0.5/internal"})),
		)
		.await;
		assert_eq!(reply.status, StatusCode::BAD_REQUEST);
		let reply = call(
			&app,
			"PATCH",
			&format!("/v1/{id}"),
			owner,
			Some(json!({"customHeaders": {"X-Evil": "a\r\nb"}})),
		)
		.await;
		assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);

		// Offset pagination is capped; cursors are not.
		let reply = call(&app, "GET", "/v1?page=1001&limit=10", owner, None).await;
		assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
		let reply = call(&app, "GET", "/v1?cursor=not-a-cursor", owner, None).await;
		assert_eq!(reply.status, StatusCode::BAD_REQUEST);
		assert_eq!(reply.body["message"], "Invalid cursor");
	})
	.await;
}

#[tokio::test]
async fn cursor_pagination_walks_every_webhook_once() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let owner = Auth::Cookie(&fx.owner_cookie);
		let mut created = Vec::new();
		for i in 0..5 {
			created
				.push(fx.create_webhook(&format!("https://example.com/{i}")).await["id"].clone());
		}
		let mut seen = Vec::new();
		let mut path = "/v1?limit=2".to_string();
		loop {
			let reply = call(&app, "GET", &path, owner, None).await;
			assert_eq!(reply.status, StatusCode::OK);
			assert_eq!(reply.body["total"], 5);
			seen.extend(
				reply.body["webhooks"]
					.as_array()
					.unwrap()
					.iter()
					.map(|w| w["id"].clone()),
			);
			match reply.body["nextCursor"].as_str() {
				Some(cursor) => path = format!("/v1?limit=2&cursor={cursor}"),
				None => break,
			}
		}
		created.reverse();
		assert_eq!(seen, created);
	})
	.await;
}

#[tokio::test]
async fn deliveries_fold_attempts_and_replays() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let member = Auth::Cookie(&fx.member_cookie);
		let hook = fx.create_webhook("https://example.com/h").await;
		let id = hook["id"].as_str().unwrap().to_string();
		let root = fx.insert_delivery(&id, None).await;
		let replay = fx.insert_delivery(&id, Some(&root)).await;
		sqlx::query(
			"INSERT INTO webhook_delivery_attempt (id, webhook_delivery_id, attempt_number, status, response_status, created_at) \
			 VALUES ($1, $2, 1, 'failed', 500, now() - interval '1 minute')",
		)
		.bind(format!("whda_{}", cuid2::create_id()))
		.bind(&root)
		.execute(&fx.state.db)
		.await
		.unwrap();

		let reply = call(&app, "GET", &format!("/v1/{id}/deliveries?status="), member, None).await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		assert_eq!(reply.body["total"], 1);
		let delivery = &reply.body["deliveries"][0];
		assert_eq!(delivery["id"], root.as_str());
		assert_eq!(delivery["eventData"], json!({"a": 1}));
		let attempts = delivery["attempts"].as_array().unwrap();
		assert_eq!(attempts.len(), 2);
		assert_eq!(attempts[0]["id"], format!("{replay}:pending"));
		assert_eq!(attempts[0]["source"], "manual");
		assert_eq!(attempts[1]["source"], "automatic");

		// A webhook that isn't ours is a 404, not a 500.
		let reply = call(&app, "GET", "/v1/wh_missing/deliveries", member, None).await;
		assert_eq!(reply.status, StatusCode::NOT_FOUND);
		let outsider = Auth::Cookie(&fx.outsider_cookie);
		let reply = call(&app, "GET", &format!("/v1/{id}/deliveries"), outsider, None).await;
		assert_eq!(reply.status, StatusCode::NOT_FOUND);
	})
	.await;
}

#[tokio::test]
async fn retry_and_trigger_need_privilege_and_respect_webhook_state() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let owner = Auth::Cookie(&fx.owner_cookie);
		let hook = fx.create_webhook("https://example.com/h").await;
		let id = hook["id"].as_str().unwrap().to_string();
		let root = fx.insert_delivery(&id, None).await;
		let path = format!("/deliveries/{root}/retry");

		for auth in [Auth::Cookie(&fx.member_cookie), Auth::Key(&fx.restricted_key)] {
			assert_eq!(call(&app, "POST", &path, auth, None).await.status, StatusCode::FORBIDDEN);
			let reply = call(
				&app,
				"POST",
				"/v1/trigger",
				auth,
				Some(json!({"event": "email.sent", "payload": {}})),
			)
			.await;
			assert_eq!(reply.status, StatusCode::FORBIDDEN);
		}

		// NATS is unreachable here: the replay is still accepted (the
		// sweeper queues it) and stays pending, never attempted.
		let reply = call(&app, "POST", &path, owner, None).await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		assert_eq!(reply.body["success"], true);
		assert_eq!(reply.body["message"], "Webhook delivery replay initiated");
		let new_id = reply.body["newDeliveryId"].as_str().unwrap().to_string();
		let (status, attempt, max, replay_of): (String, i32, i32, Option<String>) = sqlx::query_as(
			"SELECT status::text, attempt_number, max_attempts, replay_of_delivery_id FROM webhook_delivery WHERE id = $1",
		)
		.bind(&new_id)
		.fetch_one(&fx.state.db)
		.await
		.unwrap();
		assert_eq!((status.as_str(), attempt, max), ("pending", 0, 7));
		assert_eq!(replay_of.as_deref(), Some(root.as_str()));

		// Trigger reports a failed publish as success: false, without details.
		let reply = call(
			&app,
			"POST",
			"/v1/trigger",
			Auth::Key(&fx.full_key),
			Some(json!({"event": "domain.list", "payload": {"x": 1}})),
		)
		.await;
		assert_eq!(reply.status, StatusCode::OK);
		assert_eq!(
			reply.body,
			json!({"success": false, "message": "Failed to trigger webhook event"})
		);

		// Paused: 400. Deleted or another organization's: 404.
		call(&app, "PATCH", &format!("/v1/{id}"), owner, Some(json!({"status": "paused"}))).await;
		let reply = call(&app, "POST", &path, owner, None).await;
		assert_eq!(reply.status, StatusCode::BAD_REQUEST);
		assert_eq!(reply.body["message"], "Webhook is not active");
		let outsider = Auth::Cookie(&fx.outsider_cookie);
		assert_eq!(call(&app, "POST", &path, outsider, None).await.status, StatusCode::NOT_FOUND);
		call(&app, "DELETE", &format!("/v1/{id}"), owner, None).await;
		let reply = call(&app, "POST", &path, owner, None).await;
		assert_eq!(reply.status, StatusCode::NOT_FOUND);
		assert_eq!(reply.body["message"], "Webhook delivery not found");
	})
	.await;
}

/// Against the local NATS: the replay is handed to workflow on
/// `webhook.delivery.enqueue` with `Nats-Msg-Id` = the new delivery id.
#[tokio::test]
async fn retry_publishes_the_enqueue_message() {
	let nats_url = "nats://localhost:4222";
	let Ok(Ok(client)) = tokio::time::timeout(
		std::time::Duration::from_secs(2),
		async_nats::connect(nats_url),
	)
	.await
	else {
		eprintln!("skipping: local NATS not reachable");
		return;
	};
	let mut subscription = client.subscribe("webhook.delivery.enqueue").await.unwrap();
	client.flush().await.unwrap();
	with_fixture_on(nats_url, move |fx| async move {
		let hook = fx.create_webhook("https://example.com/h").await;
		let root = fx.insert_delivery(hook["id"].as_str().unwrap(), None).await;
		let reply = call(
			&fx.app(),
			"POST",
			&format!("/deliveries/{root}/retry"),
			Auth::Key(&fx.full_key),
			None,
		)
		.await;
		assert_eq!(reply.status, StatusCode::OK);
		let new_id = reply.body["newDeliveryId"].as_str().unwrap().to_string();
		let message = loop {
			let message =
				tokio::time::timeout(std::time::Duration::from_secs(5), subscription.next())
					.await
					.expect("enqueue message")
					.unwrap();
			let body: Value = serde_json::from_slice(&message.payload).unwrap();
			if body["deliveryId"] == new_id.as_str() {
				break message;
			}
		};
		assert_eq!(
			serde_json::from_slice::<Value>(&message.payload).unwrap(),
			json!({"deliveryId": new_id, "attempts": 7})
		);
		let headers = message.headers.expect("headers");
		assert_eq!(
			headers.get("Nats-Msg-Id").map(|v| v.as_str()),
			Some(new_id.as_str())
		);
	})
	.await;
}

#[tokio::test]
async fn health_and_landing_are_public() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let reply = call(&app, "GET", "/health", Auth::None, None).await;
		assert_eq!(reply.status, StatusCode::OK);
		assert_eq!(reply.body["status"], "CONNECTED");
		assert_eq!(reply.body["version"], crate::routes::landing::VERSION);
		let reply = call(&app, "GET", "/agent-card.json", Auth::None, None).await;
		assert_eq!(reply.body["name"], "Webhook Service");
		let reply = call(&app, "GET", "/openapi/json", Auth::None, None).await;
		assert_eq!(reply.status, StatusCode::OK);
		assert!(reply.body["paths"]["/api/webhook/v1/{webhook_id}/secret"]["get"].is_object());
	})
	.await;
}
