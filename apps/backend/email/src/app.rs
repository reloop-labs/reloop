//! Shared state, the route table and the OpenAPI document.

use std::sync::Arc;

use axum::{Router, routing::get};
use reloop_service::{bus::Bus, health::CachedCheck};
use utoipa::OpenApi;

use crate::{
	routes::{
		self,
		landing::{HealthOutcome, VERSION},
	},
	worker::Readiness,
};

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/email";

#[derive(Clone)]
pub struct AppState {
	pub bus: Bus,
	/// Whether every subject is subscribed.
	pub readiness: Arc<Readiness>,
	/// The last `/health` check.
	pub health: CachedCheck<HealthOutcome>,
}

/// The service has no public API: the document only names it. `/`,
/// `/agent-card.json` and `/health` were hidden in the TypeScript document.
#[derive(OpenApi)]
#[openapi(info(title = "Email Service"))]
struct ApiDoc;

pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
	spec.info.version = VERSION.to_string();
	spec.info.license = None;
	spec
}

pub fn router() -> Router<AppState> {
	use routes::landing;

	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}
