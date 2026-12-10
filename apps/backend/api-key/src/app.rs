//! Shared state, the route table and the OpenAPI document.

use std::sync::{Arc, LazyLock};

use axum::{
	Router,
	extract::FromRef,
	routing::{get, post},
};
use reloop_service::{
	auth::Authenticator,
	bus::Bus,
	cache::{Redis, RedisCache},
	openapi::ApiKeySecurity,
};
use serde_json::Value;
use sqlx::PgPool;
use utoipa::{
	Modify, OpenApi, ToSchema,
	openapi::{RefOr, Schema, schema::AdditionalProperties},
};

use crate::{
	config::Config,
	models::{
		ApiKeyListResponse, ApiKeyResponse, ApiKeyWithKeyResponse, CreateApiKeyBody,
		DeleteApiKeyResponse, UpdateApiKeyBody,
	},
	routes,
};

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/api-key";

/// Handed to every handler. `FromRef` lets a handler extract one field and
/// lets the auth extractors find the `Authenticator`.
#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	pub auth: Arc<Authenticator>,
	pub db: PgPool,
	/// Raw connection, for health checks and management rate limits.
	pub redis: Redis,
	/// The auth credential cache (`reloop-session` prefix) that revocation
	/// clears.
	pub credential_cache: RedisCache,
	pub bus: Bus,
}

#[derive(OpenApi)]
#[openapi(
	info(title = "API KEY Service"),
	paths(
		routes::api_key::create::create_api_key,
		routes::api_key::get::get_api_key,
		routes::api_key::list::list_api_keys,
		routes::api_key::update::update_api_key,
		routes::api_key::delete::delete_api_key,
		routes::api_key::rotate::rotate_api_key,
		routes::api_key::enable::enable_api_key,
		routes::api_key::disable::disable_api_key,
	),
	modifiers(&ApiKeySecurity, &ClosedBodies),
	tags((name = "API Keys"))
)]
struct ApiDoc;

/// `additionalProperties: false` on the request and response bodies, as in
/// the TypeScript document. (Request bodies still ignore unknown fields, as
/// the TypeScript service did.) Error bodies stay open.
struct ClosedBodies;

impl Modify for ClosedBodies {
	fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
		let Some(components) = openapi.components.as_mut() else {
			return;
		};
		for name in [
			CreateApiKeyBody::name(),
			UpdateApiKeyBody::name(),
			ApiKeyResponse::name(),
			ApiKeyWithKeyResponse::name(),
			ApiKeyListResponse::name(),
			DeleteApiKeyResponse::name(),
		] {
			if let Some(RefOr::T(Schema::Object(object))) =
				components.schemas.get_mut(name.as_ref())
			{
				object.additional_properties =
					Some(Box::new(AdditionalProperties::FreeForm(false)));
			}
		}
	}
}

/// `x-codeSamples` per operation id, generated from `@reloop/code-samples`.
static CODE_SAMPLES: LazyLock<serde_json::Map<String, Value>> = LazyLock::new(|| {
	serde_json::from_str(include_str!("../assets/code-samples.json"))
		.expect("assets/code-samples.json is a JSON object")
});

/// The OpenAPI document, with paths under [`PREFIX`] and code samples.
pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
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

/// All routes, relative to [`PREFIX`].
pub fn router() -> Router<AppState> {
	use routes::{api_key, landing};

	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		.route(
			"/v1",
			post(api_key::create::create_api_key).get(api_key::list::list_api_keys),
		)
		.route(
			"/v1/{api_key_id}",
			get(api_key::get::get_api_key)
				.patch(api_key::update::update_api_key)
				.delete(api_key::delete::delete_api_key),
		)
		.route(
			"/v1/rotate/{api_key_id}",
			post(api_key::rotate::rotate_api_key),
		)
		.route(
			"/v1/enable/{api_key_id}",
			post(api_key::enable::enable_api_key),
		)
		.route(
			"/v1/disable/{api_key_id}",
			post(api_key::disable::disable_api_key),
		)
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}
