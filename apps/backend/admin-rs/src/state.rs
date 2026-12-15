//! What every handler gets. `FromRef` lets a handler extract a single field
//! (`State(db): State<PgPool>`) and lets the auth extractors (`AuthAdmin`,
//! `AuthSupport`) find the `Authenticator`.
//!
//! Add a field here only for something several groups share; a group's own
//! long-lived state goes in a struct inside its folder, held by a field
//! that already exists (support keeps its sockets in `SupportHub`).

use std::sync::Arc;

use axum::extract::FromRef;
use reloop_service::{
	auth::Authenticator,
	bus::Bus,
	cache::{Redis, RedisCache},
};
use sqlx::PgPool;

use crate::{
	config::Config, health::HealthCache, request_origin::AllowedOrigins,
	routes::support::hub::SupportHub, slack::Slack,
};

#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	pub auth: Arc<Authenticator>,
	pub db: PgPool,
	/// One lazy, reconnecting Redis connection.
	pub redis: Redis,
	/// `admin:`-prefixed keys (`cache.rs`).
	pub cache: RedisCache,
	/// Lazy NATS client: subscribers and the events admin actions publish.
	pub bus: Bus,
	/// Outbound HTTP (`reloop_service::http`), e.g. the rspamd check. Never
	/// point it at a user-supplied URL.
	pub http: reqwest::Client,
	/// `/health` answers from this short cache.
	pub health: Arc<HealthCache>,
	/// Browser origins allowed to call the API with the session cookie
	/// (`BASE_URL`, `CONSOLE_BASE_URL`, `ADMIN_ALLOWED_ORIGINS`). Used by
	/// the origin guard, CORS and the support WebSocket upgrade.
	pub allowed_origins: Arc<AllowedOrigins>,
	/// Slack webhooks (`slack.rs`).
	pub slack: Arc<Slack>,
	/// Live support chat: rooms, lobby and open sockets.
	pub support: Arc<SupportHub>,
}
