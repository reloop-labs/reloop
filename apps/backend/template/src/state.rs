//! What every handler gets. `FromRef` lets a handler extract a single field
//! (`State<PgPool>`, ...) and lets the auth extractors find the
//! `Authenticator`.
//!
//! The renderer (`src/render`) and collaboration (`src/collab`) build against
//! this struct: add the handles they need as fields here rather than keeping
//! module-global state.

use std::sync::Arc;

use axum::extract::FromRef;
use reloop_service::{auth::Authenticator, bus::Bus, cache::Redis};
use sqlx::PgPool;

use crate::{config::Config, health::HealthCache};

#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	pub auth: Arc<Authenticator>,
	pub db: PgPool,
	/// One lazy, reconnecting Redis connection (health, idempotency, the
	/// test-send limit, Yjs persistence).
	pub redis: Redis,
	/// Lazy NATS client: `log.created` (audit).
	pub bus: Bus,
	/// Outbound HTTP to Reloop services (`reloop_service::http`): the mail
	/// service for test sends. Never used for user-supplied URLs.
	pub http: reqwest::Client,
	/// `/health` answers from this short cache.
	pub health: Arc<HealthCache>,
	/// Live collaboration rooms and the `/collab` socket caps
	/// (`collab::Hub::from_config(&config.ws)`).
	pub collab: Arc<crate::collab::Hub>,
	/// Chromium renderer and template thumbnails
	/// (`render::Render::from_env(db.clone())`; start with `render::spawn`).
	pub render: crate::render::Render,
	/// AI providers, limits and open AI streams (`ai::Ai::from_env()`).
	pub ai: Arc<crate::ai::Ai>,
}
