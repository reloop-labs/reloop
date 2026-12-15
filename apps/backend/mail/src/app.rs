//! The route table and the OpenAPI document. `AppState` is in `state.rs`.
//!
//! Route groups register themselves: each `routes::<group>` exposes
//! `router()` and (for public operations) `openapi()`, merged below, so
//! group work never touches this file.

use std::sync::LazyLock;

use axum::{Router, extract::DefaultBodyLimit, routing::get};
use reloop_service::{cache::Redis, middleware::idempotency::Idempotency, openapi::ApiKeySecurity};
use serde_json::Value;
use utoipa::OpenApi;

use crate::{routes, state::AppState};

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/mail";

/// Bun's default `maxRequestBodySize` (128 MiB), which the TS service ran
/// with; axum's own default (2 MB) would refuse sends with attachments.
pub const MAX_BODY_BYTES: usize = 128 * 1024 * 1024;

/// `send` and `send/batch` have their own DB-backed Idempotency-Key
/// handling (`excludePathSuffixes` in `index.ts`).
pub const IDEMPOTENCY_EXCLUDED_SUFFIXES: &[&str] = &["/mail/v1/send", "/mail/v1/send/batch"];

#[derive(OpenApi)]
#[openapi(
	info(title = "Mail Service", description = "Development documentation"),
	modifiers(&ApiKeySecurity),
	tags((name = "Mail"))
)]
struct ApiDoc;

/// `x-codeSamples` per operation id, generated from `@reloop/code-samples`
/// (`bun run samples`).
static CODE_SAMPLES: LazyLock<serde_json::Map<String, Value>> = LazyLock::new(|| {
	serde_json::from_str(include_str!("../assets/code-samples.json"))
		.expect("assets/code-samples.json is a JSON object")
});

/// The OpenAPI document: every group's operations under [`PREFIX`], with
/// code samples. Tracking routes and the admin resend are hidden, as in TS.
pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
	spec.merge(routes::send::openapi());
	spec.info.version = routes::landing::VERSION.to_string();
	spec.paths.paths = std::mem::take(&mut spec.paths.paths)
		.into_iter()
		.map(|(path, mut item)| {
			for operation in [&mut item.get, &mut item.post].into_iter().flatten() {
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
/// on POST (except the two send routes), like the TS service's global
/// `idempotencyPlugin`.
pub fn router(redis: &Redis) -> Router<AppState> {
	use routes::landing;

	let api = Router::new()
		.merge(routes::send::router())
		.merge(routes::track::router());
	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		.merge(
			Idempotency::new(redis)
				.exclude_path_suffixes(IDEMPOTENCY_EXCLUDED_SUFFIXES)
				.layer(api),
		)
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
		.layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn openapi_has_the_public_routes_with_elysia_operation_ids() {
		let spec = openapi();
		let mut ops: Vec<(String, String)> = spec
			.paths
			.paths
			.iter()
			.flat_map(|(path, item)| {
				[&item.get, &item.post]
					.into_iter()
					.flatten()
					.map(move |op| (path.clone(), op.operation_id.clone().unwrap_or_default()))
			})
			.collect();
		ops.sort();
		assert_eq!(
			ops,
			vec![
				(
					"/api/mail/v1/resend/{id}".to_string(),
					"postApiMailV1ResendById".to_string()
				),
				(
					"/api/mail/v1/send".to_string(),
					"postApiMailV1Send".to_string()
				),
				(
					"/api/mail/v1/send/batch".to_string(),
					"postApiMailV1SendBatch".to_string()
				),
			]
		);
		for item in spec.paths.paths.values() {
			for op in [&item.get, &item.post].into_iter().flatten() {
				assert!(
					op.summary.is_some() && op.description.is_some(),
					"{:?}",
					op.operation_id
				);
				assert_eq!(op.tags.as_deref(), Some(&["Mail".to_string()][..]));
			}
		}
		let send = spec.paths.paths["/api/mail/v1/send"].post.as_ref().unwrap();
		assert!(
			send.extensions
				.as_ref()
				.unwrap()
				.contains_key("x-codeSamples")
		);
		assert_eq!(spec.info.title, "Mail Service");
	}
}
