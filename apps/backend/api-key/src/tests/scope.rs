//! Access restrictions over HTTP: normalization, rejection of foreign
//! domains, the restricted-key 403, and PATCH applying name and scope as one
//! change.

use axum::http::StatusCode;
use serde_json::json;

use super::support::{call, with_fixture};

#[tokio::test]
async fn restrictions_are_normalized_and_returned() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let auth = Some(caller.plaintext_key.as_str());

		let address = format!("Ops@{}", fx.domain.to_uppercase());
		let body = json!({"name": "Mine", "scope": [{"domainId": fx.domain_id, "email": address}]});
		let reply = call(&app, "POST", "/v1", auth, Some(&body.to_string())).await;
		assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
		assert_eq!(
			reply.body["scope"],
			json!([{"domainId": fx.domain_id, "domain": fx.domain, "email": format!("ops@{}", fx.domain)}])
		);

		// An empty list gives full access again.
		let id = reply.body["id"].as_str().unwrap();
		let reply = call(
			&app,
			"PATCH",
			&format!("/v1/{id}"),
			auth,
			Some(r#"{"scope":[]}"#),
		)
		.await;
		assert_eq!(reply.status, StatusCode::OK);
		assert_eq!(reply.body["scope"], json!([]));
	})
	.await;
}

#[tokio::test]
async fn a_foreign_domain_is_rejected_before_any_key_exists() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let bad = json!({"name": "x", "scope": [{"domainId": "dom_elsewhere"}]});
		let reply = call(
			&app,
			"POST",
			"/v1",
			Some(&caller.plaintext_key),
			Some(&bad.to_string()),
		)
		.await;
		assert_eq!(reply.status, StatusCode::BAD_REQUEST);
		assert_eq!(reply.body["message"], "Invalid API key access restrictions");
		assert_eq!(fx.key_count().await, 1);
	})
	.await;
}

#[tokio::test]
async fn a_restricted_key_cannot_manage_keys() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let body = json!({"name": "Restricted", "scope": [{"domainId": fx.domain_id}]});
		let reply = call(
			&app,
			"POST",
			"/v1",
			Some(&caller.plaintext_key),
			Some(&body.to_string()),
		)
		.await;
		let restricted = reply.body["key"].as_str().unwrap().to_string();

		for (method, path) in [
			("GET", "/v1".to_string()),
			("POST", format!("/v1/rotate/{}", caller.row.id)),
		] {
			let reply = call(&app, method, &path, Some(&restricted), None).await;
			assert_eq!(reply.status, StatusCode::FORBIDDEN, "{method} {path}");
			assert_eq!(reply.body["message"], "This API key cannot manage API keys");
		}
	})
	.await;
}

#[tokio::test]
async fn patch_with_name_and_scope_applies_both() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let auth = Some(caller.plaintext_key.as_str());
		let target = fx.create_key("before").await;

		let body = json!({"name": "after", "scope": [{"domainId": fx.domain_id}]});
		let path = format!("/v1/{}", target.row.id);
		let reply = call(&app, "PATCH", &path, auth, Some(&body.to_string())).await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		assert_eq!(reply.body["name"], "after");
		assert_eq!(reply.body["scope"][0]["domainId"], fx.domain_id.as_str());

		let reply = call(
			&app,
			"PATCH",
			"/v1/api_key_missing",
			auth,
			Some(&body.to_string()),
		)
		.await;
		assert_eq!(reply.status, StatusCode::NOT_FOUND);
		assert_eq!(reply.body["message"], "API key not found");
	})
	.await;
}
