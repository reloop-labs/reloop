//! Shared state, the route table and the OpenAPI document.

use std::sync::Arc;

use axum::{
	Router,
	extract::{DefaultBodyLimit, FromRef},
	routing::{delete, get, post},
};
use reloop_service::{auth::Authenticator, cache::Redis, openapi::ApiKeySecurity};
use sqlx::PgPool;
use utoipa::OpenApi;

use crate::{config::Config, routes, storage::Storage};

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/upload";

/// Matches Bun's default request body cap. Files past the 10MB limit are
/// counted, not buffered, so the 400 can report their size.
const MAX_BODY_BYTES: usize = 128 * 1024 * 1024;

/// Handed to every handler. `FromRef` lets a handler extract one field, e.g.
/// `State(db): State<PgPool>`, and lets the auth extractors find the
/// `Authenticator`.
#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	pub auth: Arc<Authenticator>,
	pub db: PgPool,
	pub redis: Redis,
	pub storage: Storage,
}

#[derive(OpenApi)]
#[openapi(
	info(title = "Upload Service"),
	paths(
		routes::upload::upload_file::upload_file,
		routes::upload::get_file_content::get_file_content,
		routes::upload::delete_file::delete_file,
	),
	modifiers(&ApiKeySecurity),
	tags((name = "Upload"))
)]
struct ApiDoc;

/// The OpenAPI document, with paths under [`PREFIX`].
fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
	spec.info.version = routes::landing::VERSION.to_string();
	spec.paths.paths = std::mem::take(&mut spec.paths.paths)
		.into_iter()
		.map(|(path, item)| (format!("{PREFIX}{path}"), item))
		.collect();
	spec
}

/// All routes, relative to [`PREFIX`].
pub fn router() -> Router<AppState> {
	use routes::{landing, upload};

	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		.route(
			"/v1/upload",
			post(upload::upload_file::upload_file).layer(DefaultBodyLimit::max(MAX_BODY_BYTES)),
		)
		.route(
			"/v1/files/content",
			get(upload::get_file_content::get_file_content),
		)
		.route(
			"/v1/files/{file_id}",
			delete(upload::delete_file::delete_file),
		)
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}
