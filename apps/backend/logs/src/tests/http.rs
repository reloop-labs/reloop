//! The HTTP contract around the endpoints: auth, unknown routes, the
//! landing routes, the OpenAPI document.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::support::{call, with_fixture};

const AUTHED_ROUTES: [(&str, &str); 9] = [
	("GET", "/v1/list"),
	("GET", "/v1/log_1"),
	("GET", "/v1/emails"),
	("GET", "/v1/emails/eml_1"),
	("GET", "/v1/emails/stats"),
	("GET", "/v1/emails/contact-activity?email=a@b.c"),
	("GET", "/v1/contacts/ct_1/history"),
	("GET", "/v1/engagement"),
	("POST", "/v1/onboarding/dashboard"),
];

#[tokio::test]
async fn every_data_route_needs_credentials() {
	with_fixture(|fx| async move {
		let app = fx.app();
		for (method, path) in AUTHED_ROUTES {
			let reply = call(&app, method, path, None, Some(r#"{"apiKey":"x"}"#)).await;
			assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{method} {path}");
			assert_eq!(reply.body["code"], "unauthorized");
			let reply = call(
				&app,
				method,
				path,
				Some("rl_not_a_real_key_123456789"),
				None,
			)
			.await;
			assert_eq!(
				reply.status,
				StatusCode::UNAUTHORIZED,
				"{method} {path} bad key"
			);
		}
	})
	.await;
}

#[tokio::test]
async fn landing_routes_and_unknown_paths() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let health = call(&app, "GET", "/health", None, None).await;
		assert_eq!(health.status, StatusCode::OK);
		assert_eq!(health.body["version"], crate::routes::landing::VERSION);
		assert!(health.body["status"] == "CONNECTED" || health.body["status"] == "DISCONNECTED");

		// `/api/logs` itself; `serve` also trims a trailing slash.
		let landing = call(&app, "GET", "", None, None).await;
		assert!(landing.text.contains("Version: v"));
		let card = call(&app, "GET", "/agent-card.json", None, None).await;
		assert_eq!(card.body["name"], "Logs Service");
		assert_eq!(card.headers["content-type"], "application/json");

		// GET /v1/ws without an upgrade is 426, not a log lookup for "ws".
		let ws = call(&app, "GET", "/v1/ws", None, None).await;
		assert_eq!(ws.status.as_u16(), 426);
		assert_eq!(ws.body["message"], "Upgrade required");
		assert_eq!(ws.headers["x-content-type-options"], "nosniff");

		let missing = call(&app, "GET", "/v2/nothing", Some(&fx.key), None).await;
		assert_eq!(missing.status, StatusCode::NOT_FOUND);
		let wrong_method = call(&app, "POST", "/v1/list", Some(&fx.key), None).await;
		assert_eq!(wrong_method.status, StatusCode::NOT_FOUND);
	})
	.await;
}

#[tokio::test]
async fn openapi_lists_every_endpoint_with_the_typescript_operation_ids() {
	with_fixture(|fx| async move {
		let spec = call(&fx.app(), "GET", "/openapi/json", None, None)
			.await
			.body;
		let operation = |path: &str, method: &str| spec["paths"][path][method].clone();
		for (path, method, id) in [
			("/api/logs/v1/list", "get", "getApiLogsV1List"),
			("/api/logs/v1/{log_id}", "get", "getApiLogsV1ByLog_id"),
			("/api/logs/v1/emails", "get", "getApiLogsV1Emails"),
			("/api/logs/v1/emails/{id}", "get", "getApiLogsV1EmailsById"),
			(
				"/api/logs/v1/emails/stats",
				"get",
				"getApiLogsV1EmailsStats",
			),
			(
				"/api/logs/v1/emails/contact-activity",
				"get",
				"getApiLogsV1EmailsContact-activity",
			),
			(
				"/api/logs/v1/contacts/{contact_id}/history",
				"get",
				"getApiLogsV1ContactsByContact_idHistory",
			),
			("/api/logs/v1/engagement", "get", "getApiLogsV1Engagement"),
			(
				"/api/logs/v1/onboarding/dashboard",
				"post",
				"postApiLogsV1OnboardingDashboard",
			),
		] {
			let op = operation(path, method);
			assert_eq!(op["operationId"], id, "{path}");
			assert!(
				op["summary"].is_string() && op["description"].is_string(),
				"{path}"
			);
		}
		assert!(operation("/api/logs/v1/list", "get")["x-codeSamples"].is_array());
		assert!(operation("/api/logs/v1/{log_id}", "get")["x-codeSamples"].is_array());
		assert_eq!(spec["info"]["title"], "Logs Service");
		assert_eq!(spec["info"]["version"], crate::routes::landing::VERSION);
		assert_eq!(
			spec["paths"]["/api/logs/v1/ws"],
			json!({"ws": {"security": [{"apiKey": []}], "operationId": "wsApiLogsV1Ws"}})
		);
		assert_eq!(
			spec["components"]["securitySchemes"]["apiKey"]["name"],
			Value::from("x-api-key")
		);
	})
	.await;
}

/// P5: the parts of the TypeScript document the public reference and SDKs
/// are generated from (`scratch/parity-logs` has the full diff script).
#[test]
fn openapi_schemas_match_the_typescript_document() {
	let spec = serde_json::to_value(crate::app::openapi()).unwrap();
	let schemas = &spec["components"]["schemas"];
	let paths = &spec["paths"];
	let param = |path: &str, name: &str| -> Value {
		paths[path]["get"]["parameters"]
			.as_array()
			.unwrap()
			.iter()
			.find(|p| p["name"] == name)
			.unwrap_or_else(|| panic!("{path} has no {name}"))["schema"]
			.clone()
	};

	// Enums, not patterns.
	for (path, name, values) in [
		(
			"/api/logs/v1/list",
			"level",
			json!(["debug", "info", "warn", "error", "fatal"]),
		),
		(
			"/api/logs/v1/list",
			"actor_type",
			json!(["user", "api_key", "system"]),
		),
		(
			"/api/logs/v1/list",
			"environment",
			json!(["production", "development", "test"]),
		),
		(
			"/api/logs/v1/emails/stats",
			"interval",
			json!(["day", "hour"]),
		),
	] {
		assert_eq!(
			param(path, name),
			json!({"type": "string", "enum": values}),
			"{name}"
		);
	}

	// Closed bodies where TypeScript closed them.
	for schema in [
		"ListLogsResponse",
		"LogDetail",
		"ListEmailLogsResponse",
		"EmailLogFullEntry",
		"EmailStatsResponse",
		"EngagementResponse",
		"ContactActivityResponse",
		"ContactHistoryResponse",
		"OnboardingDashboardBody",
	] {
		assert_eq!(schemas[schema]["additionalProperties"], false, "{schema}");
	}

	// Real types for history changes; any JSON where TypeScript had `t.Any`.
	let scalar = json!({"anyOf": [{"type": "string"}, {"type": "number"}, {"type": "null"}]});
	assert_eq!(
		schemas["ContactHistoryChange"]["properties"]["from"],
		scalar
	);
	assert_eq!(schemas["ContactHistoryChange"]["properties"]["to"], scalar);
	for schema in ["LogEntry", "LogDetail"] {
		for field in ["metadata", "requestDetails", "request_body"] {
			let property = &schemas[schema]["properties"][field];
			assert!(
				property.get("type").is_none(),
				"{schema}.{field}: {property}"
			);
		}
	}
	assert!(
		schemas["LogDetail"]["properties"]["email"]
			.get("type")
			.is_none()
	);
	assert!(
		!schemas["LogDetail"]["required"]
			.as_array()
			.unwrap()
			.contains(&json!("email"))
	);
	let any_or_null = json!({"anyOf": [{}, {"type": "null"}]});
	assert_eq!(
		schemas["ContactHistoryEntry"]["properties"]["requestBody"],
		any_or_null
	);
	assert_eq!(
		schemas["ContactActivityEvent"]["properties"]["metadata"],
		any_or_null
	);
	assert_eq!(
		schemas["EmailEventLine"]["properties"]["metadata"],
		any_or_null
	);

	// The onboarding body is accepted in all three encodings.
	let content = &paths["/api/logs/v1/onboarding/dashboard"]["post"]["requestBody"]["content"];
	for media_type in [
		"application/json",
		"application/x-www-form-urlencoded",
		"multipart/form-data",
	] {
		assert!(content[media_type]["schema"].is_object(), "{media_type}");
	}

	assert!(spec["info"].get("license").is_none(), "{}", spec["info"]);
}

#[tokio::test]
async fn invalid_queries_are_422_and_bad_cursors_400() {
	with_fixture(|fx| async move {
		for path in [
			"/v1/list?limit=0",
			"/v1/list?level=trace",
			"/v1/list?start_date=yesterday",
			"/v1/list?limit=1&limit=2",
			"/v1/emails?limit=101",
			"/v1/emails?status=weird",
			"/v1/emails/stats?interval=week",
			"/v1/emails/contact-activity",
			"/v1/contacts/ct_1/history?limit=51",
			"/v1/engagement?end_date=2026-01-01T00:00:00",
		] {
			let reply = fx.get(path).await;
			assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{path}");
			assert_eq!(reply.body["code"], "validation_error", "{path}");
		}
		let long_id = format!("/v1/emails/{}", "x".repeat(300));
		assert_eq!(
			fx.get(&long_id).await.status,
			StatusCode::UNPROCESSABLE_ENTITY
		);
		for path in ["/v1/list?cursor=nope", "/v1/emails?cursor=e30"] {
			let reply = fx.get(path).await;
			assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
			assert_eq!(reply.body["message"], "Invalid cursor");
		}
	})
	.await;
}

/// Every skill in the agent card is a real route (reachable, 401 without
/// credentials), and every input and output it advertises is a real query
/// parameter or response field of that route in the OpenAPI document.
#[tokio::test]
async fn agent_card_lists_only_real_routes() {
	with_fixture(|fx| async move {
		let card: Value =
			serde_json::from_str(include_str!("../../assets/agent-card.json")).unwrap();
		let spec = serde_json::to_value(crate::app::openapi()).unwrap();
		let app = fx.app();
		let skills = card["skills"].as_array().unwrap();
		assert_eq!(skills.len(), 3);
		for skill in skills {
			let method = skill["method"].as_str().unwrap();
			let path = skill["path"].as_str().unwrap();
			let relative = path.strip_prefix(crate::app::PREFIX).unwrap();
			let reply = call(&app, method, relative, None, None).await;
			let expected = if relative == "/health" {
				StatusCode::OK
			} else {
				StatusCode::UNAUTHORIZED
			};
			assert_eq!(reply.status, expected, "{method} {path}");
			if relative == "/health" {
				continue;
			}

			let operation = &spec["paths"][path][method.to_lowercase()];
			let params: Vec<&str> = operation["parameters"]
				.as_array()
				.unwrap()
				.iter()
				.filter_map(|param| param["name"].as_str())
				.collect();
			for input in skill["inputSchema"].as_object().unwrap().keys() {
				assert!(
					params.contains(&input.as_str()),
					"{path}: no parameter {input}"
				);
			}
			let schema =
				operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"]
					.as_str()
					.unwrap()
					.rsplit('/')
					.next()
					.unwrap();
			let fields = &spec["components"]["schemas"][schema]["properties"];
			for output in skill["outputSchema"].as_object().unwrap().keys() {
				assert!(
					fields.get(output).is_some(),
					"{path}: no response field {output}"
				);
			}
		}
	})
	.await;
}
