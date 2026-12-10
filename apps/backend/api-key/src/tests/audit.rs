//! The audit entries published on NATS for key changes. Above all: the
//! plaintext key in create and rotate responses never reaches the log.

use axum::http::StatusCode;
use futures_util::StreamExt;
use serde_json::{Value, json};

use super::support::{call, with_fixture};
use crate::config::Config;

#[tokio::test]
async fn audit_log_never_contains_the_plaintext_key() {
	let Ok(nats) = async_nats::connect(Config::from_env().nats_url).await else {
		eprintln!("skipping: NATS not reachable");
		return;
	};
	with_fixture(|fx| async move {
		let mut subscription = nats.subscribe("log.created").await.unwrap();
		nats.flush().await.unwrap();
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let auth = Some(caller.plaintext_key.as_str());

		let reply = call(&app, "POST", "/v1", auth, Some(r#"{"name":"audited"}"#)).await;
		assert_eq!(reply.status, StatusCode::CREATED);
		let id = reply.body["id"].as_str().unwrap().to_string();
		let secret = reply.body["key"].as_str().unwrap().to_string();
		let reply = call(&app, "POST", &format!("/v1/rotate/{id}"), auth, None).await;
		let rotated = reply.body["key"].as_str().unwrap().to_string();

		let mut events = Vec::new();
		while events.len() < 2 {
			let message =
				tokio::time::timeout(std::time::Duration::from_secs(5), subscription.next())
					.await
					.expect("audit entry not published")
					.unwrap();
			let payload: Value = serde_json::from_slice(&message.payload).unwrap();
			if payload["organization_id"] == fx.org.as_str() {
				events.push(payload);
			}
		}
		for event in &events {
			let raw = event.to_string();
			assert!(!raw.contains(&secret) && !raw.contains(&rotated), "{raw}");
			assert_eq!(event["resource_id"], id.as_str());
			assert_eq!(event["actor_type"], "api_key");
			assert_eq!(event["service"], "api-key");
		}
		assert_eq!(events[0]["event"], "api_key.created");
		assert_eq!(events[0]["requestDetails"]["statusCode"], 201);
		assert_eq!(
			events[0]["requestDetails"]["requestBody"],
			json!({"name": "audited"})
		);
		assert_eq!(events[1]["event"], "api_key.rotated");
		// The full path, with the prefix that the nested router strips.
		assert_eq!(
			events[0]["requestDetails"]["endpoint"],
			"http://localhost/api/api-key/v1"
		);
		assert_eq!(
			events[1]["requestDetails"]["endpoint"],
			format!("http://localhost/api/api-key/v1/rotate/{id}")
		);
	})
	.await;
}
