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
use serde_json::{Value, json};
use sqlx::PgPool;
use utoipa::{
	Modify, OpenApi, ToSchema,
	openapi::{PathItem, RefOr, Schema, extensions::Extensions, schema::AdditionalProperties},
};

use crate::{
	config::Config,
	live::LiveHub,
	models::{
		ContactActivityResponse, ContactHistoryResponse, EmailLogFullEntry, EmailStatsResponse,
		EngagementResponse, ListEmailLogsResponse, ListLogsResponse, LogDetail,
		OnboardingDashboardBody,
	},
	routes::{
		self,
		landing::{CachedCheck, HealthOutcome},
	},
};

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/logs";

/// Handed to every handler. `FromRef` lets a handler extract one field and
/// lets the auth extractors find the `Authenticator`.
#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	pub auth: Arc<Authenticator>,
	pub db: PgPool,
	/// Raw connection, for health checks and rate limits.
	pub redis: Redis,
	/// The auth credential cache (`reloop-session` prefix) the onboarding
	/// handoff validates API keys against.
	pub credential_cache: RedisCache,
	pub bus: Bus,
	/// This instance's WebSocket clients, by organization.
	pub live: LiveHub,
	/// The last `/health` dependency check.
	pub health: CachedCheck<HealthOutcome>,
}

#[derive(OpenApi)]
#[openapi(
	info(title = "Logs Service"),
	paths(
		routes::logs::list_logs::list_logs,
		routes::logs::get_log::get_log,
		routes::logs::list_email_logs::list_email_logs,
		routes::logs::onboarding_dashboard::onboarding_dashboard,
		routes::logs::contact_activity::contact_activity,
		routes::logs::contact_history::contact_history,
		routes::logs::get_email_log::get_email_log,
		routes::logs::email_stats::email_stats,
		routes::logs::engagement::engagement,
	),
	modifiers(&ApiKeySecurity, &ClosedBodies),
	tags((name = "Logs"), (name = "Onboarding"))
)]
struct ApiDoc;

/// `additionalProperties: false` on the bodies the TypeScript document
/// closed: every 200 response and the onboarding request. (The onboarding
/// body still ignores unknown fields, as the TypeScript service did.)
struct ClosedBodies;

impl Modify for ClosedBodies {
	fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
		let Some(components) = openapi.components.as_mut() else {
			return;
		};
		for name in [
			ListLogsResponse::name(),
			LogDetail::name(),
			ListEmailLogsResponse::name(),
			EmailLogFullEntry::name(),
			EmailStatsResponse::name(),
			EngagementResponse::name(),
			ContactActivityResponse::name(),
			ContactHistoryResponse::name(),
			OnboardingDashboardBody::name(),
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

/// `/v1/ws` as the TypeScript document described it. OpenAPI has no
/// WebSocket method, so Elysia wrote a `ws` operation with only its id and
/// security; it is added as a raw key of the path item.
fn ws_path_item() -> PathItem {
	let mut item = PathItem::default();
	item.extensions = Some(Extensions::from_iter([(
		"ws",
		json!({ "security": [{ "apiKey": [] }], "operationId": "wsApiLogsV1Ws" }),
	)]));
	item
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
	// Filled from Cargo.toml, which has no license: `{"name": ""}`.
	spec.info.license = None;
	spec.paths
		.paths
		.insert("/v1/ws".to_string(), ws_path_item());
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

/// All routes, relative to [`PREFIX`]. Static segments win over `{log_id}`,
/// as in Elysia, so `/v1/list` and `/v1/ws` are never read as log ids.
pub fn router() -> Router<AppState> {
	use routes::{landing, logs, ws};

	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		.route("/v1/list", get(logs::list_logs::list_logs))
		.route("/v1/emails", get(logs::list_email_logs::list_email_logs))
		.route("/v1/emails/stats", get(logs::email_stats::email_stats))
		.route(
			"/v1/emails/contact-activity",
			get(logs::contact_activity::contact_activity),
		)
		.route("/v1/emails/{id}", get(logs::get_email_log::get_email_log))
		.route("/v1/engagement", get(logs::engagement::engagement))
		.route(
			"/v1/contacts/{contact_id}/history",
			get(logs::contact_history::contact_history),
		)
		.route(
			"/v1/onboarding/dashboard",
			post(logs::onboarding_dashboard::onboarding_dashboard),
		)
		.route("/v1/ws", get(ws::logs_ws))
		.route("/v1/{log_id}", get(logs::get_log::get_log))
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}
