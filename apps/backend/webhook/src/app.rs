//! The route table and the OpenAPI document.

use std::sync::LazyLock;

use axum::{
	Router,
	extract::DefaultBodyLimit,
	routing::{get, post},
};
use reloop_service::openapi::ApiKeySecurity;
use serde_json::Value;
use utoipa::OpenApi;

pub use crate::config::PREFIX;
use crate::{routes, state::AppState};

/// JSON bodies on the CRUD routes are small; trigger payloads are capped at
/// 256 KiB by validation, so 512 KiB leaves room for the envelope.
const BODY_LIMIT: usize = 512 * 1024;

#[derive(OpenApi)]
#[openapi(
	info(title = "Webhook Service"),
	paths(
		routes::webhook::create::create_webhook,
		routes::webhook::list::list_webhooks,
		routes::webhook::get::get_webhook,
		routes::webhook::update::update_webhook,
		routes::webhook::delete::delete_webhook,
		routes::webhook::trigger::trigger_webhook,
		routes::webhook::deliveries::list_deliveries,
		routes::webhook::secret::reveal_secret,
		routes::webhook::secret::rotate_secret,
		routes::webhook::retry::retry_delivery,
		routes::test_events::sign_test_event::sign_test_event,
		routes::test_events::send_test_event::send_test_event,
	),
	modifiers(&ApiKeySecurity),
	tags((name = "Webhooks"))
)]
struct ApiDoc;

/// `x-codeSamples` per operation id, generated from `@reloop/code-samples`
/// by `scripts/export-assets.ts`.
static CODE_SAMPLES: LazyLock<serde_json::Map<String, Value>> = LazyLock::new(|| {
	serde_json::from_str(include_str!("../assets/code-samples.json"))
		.expect("assets/code-samples.json is a JSON object")
});

/// The operationId Elysia generated: method, then each path segment with its
/// first letter upper-cased, `{param}` as `By<Param>`
/// (`/api/webhook/v1/{webhook_id}` → `getApiWebhookV1ByWebhook_id`). The docs
/// site names its API pages after these, so they must not change.
pub fn elysia_operation_id(method: &str, path: &str) -> String {
	let mut id = method.to_ascii_lowercase();
	for segment in path.split('/').filter(|s| !s.is_empty()) {
		let (prefix, name) = match segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
			Some(param) => ("By", param),
			None => ("", segment),
		};
		id.push_str(prefix);
		let mut chars = name.chars();
		if let Some(first) = chars.next() {
			id.extend(first.to_uppercase());
			id.push_str(chars.as_str());
		}
	}
	id
}

/// The OpenAPI document, with paths under [`PREFIX`], Elysia operationIds
/// and code samples.
pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
	spec.info.version = routes::landing::VERSION.to_string();
	spec.paths.paths = std::mem::take(&mut spec.paths.paths)
		.into_iter()
		.map(|(path, mut item)| {
			let full = format!("{PREFIX}{path}");
			for (method, operation) in [
				("get", &mut item.get),
				("post", &mut item.post),
				("patch", &mut item.patch),
				("delete", &mut item.delete),
				("put", &mut item.put),
			] {
				let Some(operation) = operation else { continue };
				let id = operation
					.operation_id
					.get_or_insert_with(|| elysia_operation_id(method, full.trim_end_matches('/')));
				if let Some(samples) = CODE_SAMPLES.get(id.as_str()) {
					operation
						.extensions
						.get_or_insert_with(Default::default)
						.insert("x-codeSamples".to_string(), samples.clone());
				}
			}
			(full, item)
		})
		.collect();
	spec
}

/// All routes, relative to [`PREFIX`]. Trailing slashes are trimmed before
/// routing (`reloop_service::server`), so `/v1/` is served by `/v1`.
pub fn router() -> Router<AppState> {
	use routes::{landing, webhook};

	let crud = Router::new()
		.route(
			"/v1",
			post(webhook::create::create_webhook).get(webhook::list::list_webhooks),
		)
		.route("/v1/trigger", post(webhook::trigger::trigger_webhook))
		.route(
			"/v1/{webhook_id}",
			get(webhook::get::get_webhook)
				.patch(webhook::update::update_webhook)
				// TS named this parameter `id`; the name is internal to axum.
				.delete(webhook::delete::delete_webhook),
		)
		.route(
			"/v1/{webhook_id}/deliveries",
			get(webhook::deliveries::list_deliveries),
		)
		.route(
			"/v1/{webhook_id}/secret",
			get(webhook::secret::reveal_secret),
		)
		.route(
			"/v1/{webhook_id}/rotate-secret",
			post(webhook::secret::rotate_secret),
		)
		.route(
			"/deliveries/{delivery_id}/retry",
			post(webhook::retry::retry_delivery),
		)
		.layer(DefaultBodyLimit::max(BODY_LIMIT));

	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		.merge(crud)
		.nest("/v1", routes::test_events::router())
		.nest("/v1", routes::listen::router())
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn operation_ids_match_the_typescript_service() {
		let spec = serde_json::to_value(openapi()).unwrap();
		let mut ids: Vec<(String, String, String)> = Vec::new();
		for (path, item) in spec["paths"].as_object().unwrap() {
			for (method, op) in item.as_object().unwrap() {
				ids.push((
					method.clone(),
					path.clone(),
					op["operationId"].as_str().unwrap().to_string(),
				));
			}
		}
		for (method, path, id) in [
			("post", "/api/webhook/v1/", "postApiWebhookV1"),
			("get", "/api/webhook/v1/", "getApiWebhookV1"),
			(
				"get",
				"/api/webhook/v1/{webhook_id}",
				"getApiWebhookV1ByWebhook_id",
			),
			(
				"patch",
				"/api/webhook/v1/{webhook_id}",
				"patchApiWebhookV1ByWebhook_id",
			),
			("delete", "/api/webhook/v1/{id}", "deleteApiWebhookV1ById"),
			("post", "/api/webhook/v1/trigger", "postApiWebhookV1Trigger"),
			(
				"get",
				"/api/webhook/v1/{webhook_id}/deliveries",
				"getApiWebhookV1ByWebhook_idDeliveries",
			),
			(
				"get",
				"/api/webhook/v1/{webhook_id}/secret",
				"getApiWebhookV1ByWebhook_idSecret",
			),
			(
				"post",
				"/api/webhook/v1/{webhook_id}/rotate-secret",
				"postApiWebhookV1ByWebhook_idRotate-secret",
			),
			(
				"post",
				"/api/webhook/deliveries/{delivery_id}/retry",
				"postApiWebhookDeliveriesByDelivery_idRetry",
			),
			(
				"post",
				"/api/webhook/v1/sign-test-event",
				"postApiWebhookV1Sign-test-event",
			),
			(
				"post",
				"/api/webhook/v1/send-test-event",
				"postApiWebhookV1Send-test-event",
			),
		] {
			assert!(
				ids.contains(&(method.into(), path.into(), id.into())),
				"missing {method} {path} {id}: {ids:?}"
			);
			// Explicit ids follow the same rule as generated ones.
			assert_eq!(elysia_operation_id(method, path.trim_end_matches('/')), id);
		}
		// Every documented operation has a summary and a description (AGENTS.md).
		for item in spec["paths"].as_object().unwrap().values() {
			for op in item.as_object().unwrap().values() {
				assert!(op["summary"].is_string(), "{op}");
				assert!(op["description"].is_string(), "{op}");
			}
		}
		let create = &spec["paths"]["/api/webhook/v1/"]["post"];
		assert!(create["x-codeSamples"].is_array());
	}
}
