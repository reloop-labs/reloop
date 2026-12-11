//! The route table and the OpenAPI document.

use std::sync::LazyLock;

use axum::{Router, routing::get};
use reloop_service::{cache::Redis, middleware::idempotency::Idempotency, openapi::ApiKeySecurity};
use serde_json::Value;
use utoipa::OpenApi;

use crate::{routes, state::AppState};

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/contacts";

#[derive(OpenApi)]
#[openapi(
	info(title = "Contacts Service"),
	modifiers(&ApiKeySecurity),
	tags(
		(name = "Contacts"),
		(name = "Channels"),
		(name = "Groups"),
		(name = "Properties"),
		(name = "Preferences"),
	)
)]
struct ApiDoc;

/// `x-codeSamples` per operation id, generated from `@reloop/code-samples`
/// (`bun run samples`).
static CODE_SAMPLES: LazyLock<serde_json::Map<String, Value>> = LazyLock::new(|| {
	serde_json::from_str(include_str!("../assets/code-samples.json"))
		.expect("assets/code-samples.json is a JSON object")
});

/// The OpenAPI document: every module's `/v1` operations under [`PREFIX`],
/// with code samples.
pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
	// B's modules expose `openapi()`, C's a `#[derive(OpenApi)]` struct.
	for module in [
		routes::contact::openapi(),
		routes::suppression::openapi(),
		routes::export::ExportApi::openapi(),
		routes::channel::openapi(),
		routes::group::openapi(),
		routes::property::openapi(),
		routes::preferences::PreferencesApi::openapi(),
	] {
		spec.merge(module);
	}
	spec.info.version = routes::landing::VERSION.to_string();
	spec.paths.paths = std::mem::take(&mut spec.paths.paths)
		.into_iter()
		.map(|(path, mut item)| {
			for operation in [
				&mut item.get,
				&mut item.post,
				&mut item.patch,
				&mut item.delete,
				&mut item.put,
			]
			.into_iter()
			.flatten()
			{
				let samples = operation
					.operation_id
					.as_deref()
					.and_then(|id| CODE_SAMPLES.get(id));
				if let Some(samples) = samples {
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

/// All routes, relative to [`PREFIX`]. API routes honour `Idempotency-Key`
/// on POST, like the TS service's global `idempotencyPlugin`.
pub fn router(redis: &Redis) -> Router<AppState> {
	use routes::landing;

	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		.merge(Idempotency::new(redis).layer(routes::router()))
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn openapi_paths_are_prefixed_and_versioned() {
		let spec = openapi();
		assert_eq!(spec.info.title, "Contacts Service");
		assert_eq!(spec.info.version, routes::landing::VERSION);
		for path in spec.paths.paths.keys() {
			assert!(path.starts_with("/api/contacts/v1/"), "{path}");
		}
	}

	#[test]
	fn code_samples_are_keyed_by_ts_operation_ids() {
		assert!(CODE_SAMPLES.contains_key("postApiContactsV1Create"));
		assert!(CODE_SAMPLES.values().all(Value::is_array));
	}

	/// Building the router panics on overlapping routes, so this checks the
	/// mounting of every module (including the dual contact mount).
	#[tokio::test]
	async fn router_builds_without_conflicts() {
		let redis = Redis::open("redis://127.0.0.1:1").unwrap();
		let _ = router(&redis);
	}

	/// Contact routes answer at both the legacy and the `/v1` path (an auth
	/// guard's 401, not a 404); unknown paths are 404. Needs no dependency:
	/// clients are lazy and a request without credentials never reaches them.
	#[tokio::test]
	async fn contact_routes_are_mounted_twice() {
		use axum::{body::Body, http::Request};
		use tower::ServiceExt;

		let config = std::sync::Arc::new(crate::config::Config::from_env());
		let state = crate::build_state(config).unwrap();
		let app = reloop_service::server::build(
			PREFIX,
			router(&state.redis),
			reloop_service::middleware::rate_limit::RateLimit::from_env(state.redis.clone()),
			state,
		);
		let status = |path: &'static str| {
			let app = app.clone();
			async move {
				let request = Request::get(path)
					.header("user-agent", "contacts-test")
					.body(Body::empty())
					.unwrap();
				app.oneshot(request).await.unwrap().status().as_u16()
			}
		};
		assert_eq!(status("/api/contacts/export").await, 401);
		assert_eq!(status("/api/contacts/v1/export").await, 401);
		assert_eq!(status("/api/contacts/v2/export").await, 404);
		assert_eq!(status("/api/contacts/agent-card.json").await, 200);
	}
}
