//! The HTTP contract end to end: status codes, response shapes, limit
//! headers, the OpenAPI document and the agent card.

use std::sync::Arc;

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::support::{FakeBus, FakeCache, call, with_fixture};
use crate::{
	config::Config,
	db::ScopeRow,
	routes::api_key::{DISABLE_LIMIT, limit_key},
};

#[tokio::test]
async fn requests_without_credentials_are_401() {
	with_fixture(|fx| async move {
		let reply = call(&fx.app(), "GET", "/v1", None, None).await;
		assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
		assert_eq!(reply.body["code"], "unauthorized");
	})
	.await;
}

/// The secure headers wrap every response, including auth rejections from
/// extractors and the router's 404s.
#[tokio::test]
async fn error_responses_carry_the_secure_headers() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let auth = Some(caller.plaintext_key.as_str());
		for (method, path, key, status) in [
			(
				"POST",
				"/v1/disable/api_key_x",
				None,
				StatusCode::UNAUTHORIZED,
			),
			("GET", "/v1/api_key_missing", auth, StatusCode::NOT_FOUND),
			("GET", "/v2/nothing", auth, StatusCode::NOT_FOUND),
		] {
			let reply = call(&app, method, path, key, None).await;
			assert_eq!(reply.status, status, "{method} {path}");
			for (name, value) in [
				("x-content-type-options", "nosniff"),
				("x-frame-options", "DENY"),
				("referrer-policy", "strict-origin-when-cross-origin"),
				(
					"content-security-policy",
					"default-src 'none'; frame-ancestors 'none'",
				),
			] {
				assert_eq!(reply.headers[name], value, "{name} on {method} {path}");
			}
			assert!(reply.headers.contains_key("permissions-policy"));
		}
	})
	.await;
}

#[tokio::test]
async fn full_lifecycle_over_http() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let auth = Some(caller.plaintext_key.as_str());

		let reply = call(&app, "POST", "/v1", auth, Some(r#"{"name":"Mine"}"#)).await;
		assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
		assert_eq!(reply.headers["ratelimit-limit"], "10");
		assert_eq!(reply.headers["ratelimit-remaining"], "9");
		let created = reply.body;
		let id = created["id"].as_str().unwrap().to_string();
		let secret = created["key"].as_str().unwrap().to_string();
		assert_eq!(created["object"], "api_key");
		assert_eq!(created["event"], "api-key.create");
		assert_eq!(created["scope"], json!([]));
		let mut fields: Vec<&str> = created.as_object().unwrap().keys().map(String::as_str).collect();
		fields.sort_unstable();
		assert_eq!(
			fields,
			["createdAt", "enabled", "event", "id", "key", "name", "object", "permissions", "scope", "updatedAt"]
		);

		let reply = call(&app, "GET", &format!("/v1/{id}"), auth, None).await;
		assert_eq!(reply.status, StatusCode::OK);
		assert_eq!(reply.body["event"], "api-key.get");
		assert_eq!(reply.body["createdBy"]["id"], fx.user.as_str());
		assert!(reply.body.get("key").is_none());
		assert!(reply.headers.get("ratelimit-limit").is_some_and(|v| v != "10"));

		let reply = call(&app, "PATCH", &format!("/v1/{id}"), auth, Some("{}")).await;
		assert_eq!(reply.status, StatusCode::BAD_REQUEST);
		assert_eq!(reply.body["message"], "Nothing to update");
		let reply = call(&app, "PATCH", &format!("/v1/{id}"), auth, Some(r#"{"name":"Renamed"}"#)).await;
		assert_eq!(reply.body["name"], "Renamed");
		assert_eq!(reply.body["event"], "api-key.update");

		let reply = call(&app, "POST", &format!("/v1/rotate/{id}"), auth, None).await;
		assert_eq!(reply.status, StatusCode::OK);
		assert_eq!(reply.body["event"], "api-key.update");
		assert_ne!(reply.body["key"], secret.as_str());
		let reply = call(&app, "POST", &format!("/v1/disable/{id}"), auth, None).await;
		assert_eq!(reply.body["enabled"], false);
		let reply = call(&app, "POST", &format!("/v1/enable/{id}"), auth, None).await;
		assert_eq!(reply.body["enabled"], true);
		assert_eq!(reply.headers["ratelimit-limit"], "30");

		let reply = call(&app, "DELETE", &format!("/v1/{id}"), auth, None).await;
		assert_eq!(reply.status, StatusCode::OK);
		assert_eq!(reply.headers["ratelimit-limit"], "20");
		assert_eq!(
			reply.body,
			json!({"id": id, "message": "API key deleted successfully", "object": "api_key", "event": "api-key.delete"})
		);
		let reply = call(&app, "GET", &format!("/v1/{id}"), auth, None).await;
		assert_eq!(reply.status, StatusCode::NOT_FOUND);
		assert_eq!(reply.body["message"], "API key not found");
		let reply = call(&app, "POST", &format!("/v1/rotate/{id}"), auth, None).await;
		assert_eq!(reply.status, StatusCode::NOT_FOUND);
	})
	.await;
}

#[tokio::test]
async fn management_limit_returns_429_with_retry_after() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let auth = Some(caller.plaintext_key.as_str());
		for _ in 0..10 {
			let reply = call(&app, "POST", "/v1", auth, Some(r#"{"name":"n"}"#)).await;
			assert_eq!(reply.status, StatusCode::CREATED);
		}
		let reply = call(&app, "POST", "/v1", auth, Some(r#"{"name":"n"}"#)).await;
		assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
		assert_eq!(reply.headers["ratelimit-remaining"], "0");
		assert!(reply.headers.contains_key("retry-after"));
		assert!(reply.body["retryAfter"].is_i64());
		assert_eq!(fx.key_count().await, 11);
	})
	.await;
}

/// A restricted (or leaked) key cannot use up the management limit, and
/// each caller has its own bucket, so admins can still disable and delete
/// keys during an incident.
#[tokio::test]
async fn management_limits_are_per_caller_and_skip_refused_keys() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let restricted = fx
			.credential(&FakeCache::ok(), &FakeBus::ok())
			.create(
				&fx.org,
				&fx.user,
				"restricted",
				&[ScopeRow {
					domain_id: fx.domain_id.clone(),
					email: None,
				}],
			)
			.await
			.unwrap();
		let (admin, other_admin) = (fx.create_key("admin").await, fx.create_key("other").await);
		let target = fx.create_key("target").await;
		let disable = format!("/v1/disable/{}", target.row.id);

		for _ in 0..(DISABLE_LIMIT.max + 5) {
			let reply = call(
				&app,
				"POST",
				&disable,
				Some(&restricted.plaintext_key),
				None,
			)
			.await;
			assert_eq!(reply.status, StatusCode::FORBIDDEN);
		}
		for (caller, remaining) in [(&admin, "29"), (&admin, "28"), (&other_admin, "29")] {
			let reply = call(&app, "POST", &disable, Some(&caller.plaintext_key), None).await;
			assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
			assert_eq!(reply.headers["ratelimit-remaining"], remaining);
		}

		let mut conn = fx.state.redis.conn().await.unwrap();
		for (key, expected) in [
			(&restricted, None),
			(&admin, Some(2)),
			(&other_admin, Some(1)),
		] {
			let bucket = limit_key(&DISABLE_LIMIT, &fx.org, &format!("key:{}", key.row.id));
			let count: Option<i64> = redis::AsyncCommands::get(&mut conn, bucket).await.unwrap();
			assert_eq!(count, expected);
		}
	})
	.await;
}

#[tokio::test]
async fn openapi_documents_every_operation_with_code_samples() {
	let spec = serde_json::to_value(crate::app::openapi()).unwrap();
	assert_eq!(spec["info"]["title"], "API KEY Service");
	assert_eq!(spec["info"]["version"], env!("CARGO_PKG_VERSION"));
	let mut operation_ids = Vec::new();
	for (path, item) in spec["paths"].as_object().unwrap() {
		assert!(path.starts_with("/api/api-key/v1/"), "{path}");
		for operation in item.as_object().unwrap().values() {
			let samples = operation["x-codeSamples"].as_array().unwrap();
			assert!(!samples.is_empty(), "{path}");
			for sample in samples {
				for field in ["id", "lang", "label", "source"] {
					assert!(sample[field].is_string(), "{path} sample {field}");
				}
			}
			assert!(operation["summary"].is_string() && operation["description"].is_string());
			operation_ids.push(operation["operationId"].as_str().unwrap());
		}
	}
	// The docs site names its API reference pages after these.
	operation_ids.sort_unstable();
	assert_eq!(
		operation_ids,
		[
			"deleteApiApi-keyV1ByApi_key_id",
			"getApiApi-keyV1",
			"getApiApi-keyV1ByApi_key_id",
			"patchApiApi-keyV1ByApi_key_id",
			"postApiApi-keyV1",
			"postApiApi-keyV1DisableByApi_key_id",
			"postApiApi-keyV1EnableByApi_key_id",
			"postApiApi-keyV1RotateByApi_key_id",
		]
	);
}

/// The schemas match the TypeScript document the SDKs are generated from.
#[test]
fn openapi_schemas_match_the_typescript_document() {
	let spec = serde_json::to_value(crate::app::openapi()).unwrap();
	let schemas = &spec["components"]["schemas"];
	let required = |schema: &str| -> Vec<String> {
		serde_json::from_value(schemas[schema]["required"].clone()).unwrap()
	};
	let nullable = |schema: &str, field: &str| {
		schemas[schema]["properties"][field]["type"]
			.as_array()
			.is_some_and(|types| types.contains(&json!("null")))
	};

	let always_present = [
		"name",
		"start",
		"prefix",
		"refillInterval",
		"refillAmount",
		"lastRefillAt",
		"remaining",
		"lastRequest",
		"expiresAt",
		"permissions",
		"metadata",
	];
	for field in always_present {
		assert!(
			required("ApiKeyResponse").contains(&field.to_string()),
			"{field}"
		);
		assert!(nullable("ApiKeyResponse", field), "{field}");
	}
	assert!(!required("ApiKeyResponse").contains(&"createdBy".to_string()));
	let created_by = &schemas["ApiKeyResponse"]["properties"]["createdBy"];
	assert_eq!(created_by["$ref"], "#/components/schemas/CreatedBy");
	assert!(created_by.get("oneOf").is_none());
	assert_eq!(required("CreatedBy"), ["id", "name", "image", "email"]);
	assert_eq!(required("ScopeView"), ["domainId", "domain", "email"]);
	assert!(required("ApiKeyListResponse").contains(&"nextCursor".to_string()));
	assert!(nullable("ApiKeyListResponse", "nextCursor"));

	for schema in [
		"ApiKeyResponse",
		"ApiKeyWithKeyResponse",
		"ApiKeyListResponse",
		"DeleteApiKeyResponse",
	] {
		assert_eq!(
			schemas[schema]["properties"]["object"]["const"], "api_key",
			"{schema}"
		);
	}
	for schema in [
		"CreateApiKeyBody",
		"UpdateApiKeyBody",
		"ApiKeyResponse",
		"ApiKeyWithKeyResponse",
		"ApiKeyListResponse",
		"DeleteApiKeyResponse",
	] {
		assert_eq!(schemas[schema]["additionalProperties"], false, "{schema}");
	}
	assert!(
		schemas["ApiErrorBody"]
			.get("additionalProperties")
			.is_none()
	);
	// Optional request fields may be omitted, not sent as null.
	assert!(!nullable("UpdateApiKeyBody", "name"));
	assert!(!nullable("UpdateApiKeyBody", "scope"));
	assert!(!nullable("CreateApiKeyBody", "scope"));
}

/// Every skill in the agent card names a route that exists with that method:
/// unauthenticated, each answers 401 (or 200 for health), never 404 or 405.
#[tokio::test]
async fn agent_card_lists_only_real_routes() {
	let card: Value = serde_json::from_str(include_str!("../../assets/agent-card.json")).unwrap();
	let state = crate::build_state(Arc::new(Config::from_env())).unwrap();
	let app = reloop_service::server::build(
		crate::app::PREFIX,
		crate::app::router(),
		reloop_service::middleware::rate_limit::RateLimit::from_env(state.redis.clone()),
		state,
	);
	let skills = card["skills"].as_array().unwrap();
	assert_eq!(skills.len(), 9);
	for skill in skills {
		let method = skill["method"].as_str().unwrap();
		let path = skill["path"].as_str().unwrap();
		let relative = path
			.strip_prefix(crate::app::PREFIX)
			.unwrap()
			.replace("{api_key_id}", "api_key_card_test");
		let body = (method == "POST" || method == "PATCH").then_some("{}");
		let reply = call(&app, method, &relative, None, body).await;
		let expected = if relative == "/health" {
			StatusCode::OK
		} else {
			StatusCode::UNAUTHORIZED
		};
		assert_eq!(reply.status, expected, "{method} {path}");
	}
}
