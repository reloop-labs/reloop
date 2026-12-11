//! What every handler and the send engine get. `FromRef` lets a handler
//! extract a single field (`State<PgPool>`, ...) and lets the auth extractors
//! find the `Authenticator`.
//!
//! The engine (`src/engine`) builds against this struct; add fields here
//! rather than keeping engine-only state elsewhere.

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
	/// One lazy, reconnecting Redis connection (health, idempotency).
	pub redis: Redis,
	/// Lazy NATS client: `log.created` (audit) and the engine's subscribers.
	pub bus: Bus,
	/// Outbound HTTP (`reloop_service::http`): the mail service.
	pub http: reqwest::Client,
	/// The `campaign-send` BullMQ queue, shared with the TS service
	/// (`engine::queue::CampaignQueue::new(&config.redis_url, redis.clone())`).
	pub jobs: crate::engine::queue::CampaignQueue,
	/// `/health` answers from this short cache.
	pub health: Arc<HealthCache>,
}
