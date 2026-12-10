//! Request validation over HTTP: 400 for malformed JSON, 422 with field
//! paths for invalid input, checked before the management limit is counted.

use axum::http::StatusCode;

use super::support::{call, with_fixture};

#[tokio::test]
async fn invalid_bodies_are_rejected_before_the_limit_is_counted() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let auth = Some(caller.plaintext_key.as_str());

		let reply = call(&app, "POST", "/v1", auth, Some("{}")).await;
		assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
		assert_eq!(reply.body["code"], "validation_error");
		assert_eq!(reply.body["errors"][0]["path"], "/name");

		let reply = call(&app, "POST", "/v1", auth, Some("{nope")).await;
		assert_eq!(reply.status, StatusCode::BAD_REQUEST);
		assert_eq!(reply.body["message"], "Malformed request body");

		let reply = call(
			&app,
			"PATCH",
			&format!("/v1/{}", caller.row.id),
			auth,
			Some(r#"{"name":null}"#),
		)
		.await;
		assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
		assert_eq!(reply.body["errors"][0]["path"], "/name");

		// None of the above used up the create limit.
		let reply = call(&app, "POST", "/v1", auth, Some(r#"{"name":"ok"}"#)).await;
		assert_eq!(reply.status, StatusCode::CREATED);
		assert_eq!(reply.headers["ratelimit-remaining"], "9");
	})
	.await;
}

#[tokio::test]
async fn invalid_list_queries_are_422() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let auth = Some(caller.plaintext_key.as_str());
		for (query, path) in [
			("limit=0", "/limit"),
			("limit=101", "/limit"),
			("page=0", "/page"),
			// Fractions used to pass validation and fail at the SQL with a 500.
			("page=1.5", "/page"),
			("limit=2.5", "/limit"),
			("enabled=yes", "/enabled"),
			("sort=name", "/sort"),
		] {
			let reply = call(&app, "GET", &format!("/v1?{query}"), auth, None).await;
			assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
			assert_eq!(reply.body["errors"][0]["path"], path, "{query}");
		}
		let reply = call(&app, "GET", "/v1?page=2.0&limit=1", auth, None).await;
		assert_eq!(reply.status, StatusCode::OK);
		assert_eq!(reply.body["page"], 2);
	})
	.await;
}

#[tokio::test]
async fn oversized_or_control_character_inputs_are_422() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let auth = Some(caller.plaintext_key.as_str());
		let long_id = format!("api_key_{}", "a".repeat(248));
		for (method, path, field) in [
			("GET", format!("/v1/{long_id}"), "/api_key_id"),
			("DELETE", format!("/v1/{long_id}"), "/api_key_id"),
			(
				"POST",
				"/v1/disable/api_key_x%0Ay".to_string(),
				"/api_key_id",
			),
			("POST", "/v1/rotate/api_key_%00".to_string(), "/api_key_id"),
			("GET", format!("/v1?q={}", "q".repeat(256)), "/q"),
			("GET", format!("/v1?userId={}", "u".repeat(256)), "/userId"),
		] {
			let reply = call(&app, method, &path, auth, None).await;
			assert_eq!(
				reply.status,
				StatusCode::UNPROCESSABLE_ENTITY,
				"{method} {path}"
			);
			assert_eq!(reply.body["errors"][0]["path"], field, "{method} {path}");
			assert!(!reply.body.to_string().contains(&long_id));
		}
		// Rejected before the management limit is counted.
		let reply = call(
			&app,
			"POST",
			&format!("/v1/disable/{}", caller.row.id),
			auth,
			None,
		)
		.await;
		assert_eq!(reply.headers["ratelimit-remaining"], "29");
	})
	.await;
}
