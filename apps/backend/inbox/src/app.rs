//! The route table and the OpenAPI document. `AppState` is in `state.rs`.
//!
//! Each route group lives in `routes/<group>/` and exposes `router()` and
//! `Doc`; this file only merges them, so groups are ported without editing
//! it.

use std::sync::LazyLock;

use axum::{Router, routing::get};
use reloop_service::openapi::ApiKeySecurity;
use serde_json::Value;
use utoipa::OpenApi;

pub use crate::config::PREFIX;
use crate::{routes, state::AppState};

#[derive(OpenApi)]
#[openapi(
	info(title = "Inbox Service"),
	modifiers(&ApiKeySecurity),
	tags(
		(name = "Mailboxes"),
		(name = "Messages"),
		(name = "Threads"),
		(name = "Webhooks"),
		(name = "Labels"),
		(name = "Notes"),
		(name = "Drafts"),
		(name = "AI"),
	)
)]
struct ApiDoc;

/// Every group's operations, in the TS registration order (`index.ts`).
fn group_docs() -> Vec<utoipa::openapi::OpenApi> {
	use routes::*;
	vec![
		mailboxes::Doc::openapi(),
		messages::Doc::openapi(),
		compose::Doc::openapi(),
		threads::Doc::openapi(),
		webhooks::Doc::openapi(),
		labels::Doc::openapi(),
		notes::Doc::openapi(),
		drafts::Doc::openapi(),
		ai::Doc::openapi(),
	]
}

/// `x-codeSamples` per operation id, generated from `@reloop/code-samples`
/// by `scripts/export-assets.ts`.
static CODE_SAMPLES: LazyLock<serde_json::Map<String, Value>> = LazyLock::new(|| {
	serde_json::from_str(include_str!("../assets/code-samples.json"))
		.expect("assets/code-samples.json is a JSON object")
});

/// The OpenAPI document, with paths under [`PREFIX`] and code samples. Every
/// operation names its TS operationId explicitly.
pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
	for doc in group_docs() {
		spec.merge(doc);
	}
	spec.info.version = routes::landing::VERSION.to_string();
	spec.paths.paths = std::mem::take(&mut spec.paths.paths)
		.into_iter()
		.map(|(path, mut item)| {
			for operation in [
				&mut item.get,
				&mut item.post,
				&mut item.put,
				&mut item.patch,
				&mut item.delete,
			]
			.into_iter()
			.flatten()
			{
				if let Some(samples) = operation
					.operation_id
					.as_deref()
					.and_then(|id| CODE_SAMPLES.get(id))
				{
					operation
						.extensions
						.get_or_insert_with(Default::default)
						.insert("x-codeSamples".to_string(), samples.clone());
				}
			}
			(format!("{PREFIX}{path}"), item)
		})
		.collect();
	spec
}

/// All routes, relative to [`PREFIX`]. Trailing slashes are trimmed before
/// routing (`reloop_service::server`), so `/v1/messages/` is served by
/// `/v1/messages`. Static segments win over `{param}` in axum regardless of
/// order (`/v1/messages/sent`, `/v1/labels/threads/{threadId}`).
pub fn router() -> Router<AppState> {
	use routes::*;

	Router::new()
		.route("/", get(landing::landing))
		.route("/health", get(landing::health))
		.merge(mailboxes::router())
		.merge(messages::router())
		.merge(compose::router())
		.merge(threads::router())
		.merge(webhooks::router())
		.merge(labels::router())
		.merge(notes::router())
		.merge(drafts::router())
		.merge(ai::router())
		.merge(ws::router())
		.merge(internal::router())
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeSet;

	use super::*;

	/// `(method, path, operationId, summary, tag)` of every documented TS
	/// operation, from the TS service's own document.
	fn ts_operations() -> BTreeSet<(String, String, String, String, String)> {
		let spec: Value =
			serde_json::from_str(include_str!("../fixtures/ts-openapi.json")).unwrap();
		let mut out = BTreeSet::new();
		for (path, item) in spec["paths"].as_object().unwrap() {
			for (method, op) in item.as_object().unwrap() {
				if method == "ws" {
					continue;
				}
				out.insert((
					method.clone(),
					path.clone(),
					op["operationId"].as_str().unwrap().to_string(),
					op["summary"].as_str().unwrap_or_default().to_string(),
					op["tags"][0].as_str().unwrap_or_default().to_string(),
				));
			}
		}
		out
	}

	#[test]
	fn openapi_matches_the_typescript_service() {
		let spec = serde_json::to_value(openapi()).unwrap();
		let mut ours = BTreeSet::new();
		for (path, item) in spec["paths"].as_object().unwrap() {
			for (method, op) in item.as_object().unwrap() {
				// AGENTS.md: every operation has a summary and a description.
				assert!(op["summary"].is_string(), "{method} {path}");
				assert!(op["description"].is_string(), "{method} {path}");
				ours.insert((
					method.clone(),
					path.clone(),
					op["operationId"].as_str().unwrap().to_string(),
					op["summary"].as_str().unwrap().to_string(),
					op["tags"][0].as_str().unwrap_or_default().to_string(),
				));
			}
		}
		assert_eq!(ours, ts_operations());
		assert_eq!(ours.len(), 63);
	}

	#[test]
	fn every_code_sample_lands_on_an_operation() {
		let spec = serde_json::to_value(openapi()).unwrap();
		let with_samples = spec["paths"]
			.as_object()
			.unwrap()
			.values()
			.flat_map(|item| item.as_object().unwrap().values())
			.filter(|op| op["x-codeSamples"].is_array())
			.count();
		assert_eq!(with_samples, CODE_SAMPLES.len());
		assert_eq!(with_samples, 31);
	}

	#[test]
	fn the_route_table_builds() {
		// Overlapping routes panic when the router is built.
		let _ = router();
	}

	/// Elysia's per-method trees: a method a static path does not serve
	/// reaches that method's `/:id` route (here its `auth` answers 401); a
	/// method neither serves stays the generic 404.
	#[tokio::test]
	async fn static_paths_fall_through_to_the_id_route() {
		use axum::{
			body::{Body, to_bytes},
			http::{Request, StatusCode},
		};
		use tower::ServiceExt;

		let mut config = crate::config::Config::from_env();
		// Nothing may be reachable: the rate limiter fails open.
		config.redis_url = "redis://127.0.0.1:1".into();
		config.pg_url = "postgresql://u:p@127.0.0.1:1/x".into();
		let state = crate::build_state(std::sync::Arc::new(config)).unwrap();
		let app = crate::service(state);
		let call = |method: &'static str, path: &'static str| {
			let app = app.clone();
			async move {
				let response = app
					.oneshot(
						Request::builder()
							.method(method)
							.uri(format!("{PREFIX}{path}"))
							.header("user-agent", "inbox-test")
							.header("content-type", "application/json")
							.body(Body::from("{}"))
							.unwrap(),
					)
					.await
					.unwrap();
				let status = response.status();
				let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
				let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
				(
					status,
					body["message"].as_str().unwrap_or_default().to_string(),
				)
			}
		};
		for (method, path) in [
			("PATCH", "/v1/messages/sent"),
			("DELETE", "/v1/messages/sent"),
			("GET", "/v1/messages/batch"),
			("PATCH", "/v1/messages/send"),
			("GET", "/v1/messages/send"),
			("PATCH", "/v1/threads/batch"),
			("GET", "/v1/mailboxes/create"),
			("DELETE", "/v1/mailboxes/selected"),
			("PATCH", "/v1/mailboxes/list"),
			("PATCH", "/v1/notes/reorder"),
		] {
			let (status, _) = call(method, path).await;
			assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
		}
		for (method, path) in [
			("POST", "/v1/messages/sent"),
			("PUT", "/v1/messages/send"),
			("GET", "/v1/notes/reorder"),
			("POST", "/v1/mailboxes/list"),
		] {
			let (status, message) = call(method, path).await;
			assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
			assert_eq!(message, "Not found", "{method} {path}");
		}
	}
}
