//! What every handler, worker and subscriber gets. `FromRef` lets a handler
//! extract a single field (`State<PgPool>`, ...) and lets the auth extractors
//! find the `Authenticator`.
//!
//! The engine (`src/engine`), webhook delivery (`src/webhooks`) and domain
//! verification (`src/domain_verification`) build against this struct; add
//! fields here rather than keeping subsystem state elsewhere.

use std::sync::Arc;

use axum::extract::FromRef;
use reloop_service::{auth::Authenticator, bus::Bus, cache::Redis};
use reloop_webhook_delivery::{http::PinnedClient, secret::SecretCodec};
use sqlx::PgPool;

use crate::{config::Config, health::HealthCache};

#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	pub auth: Arc<Authenticator>,
	pub db: PgPool,
	/// One lazy, reconnecting Redis connection (health, idempotency).
	pub redis: Redis,
	/// Lazy NATS client: subscribers, `contact.created`, `log.created`.
	pub bus: Bus,
	/// Outbound HTTP to sibling services (`reloop_service::http`): mail send.
	pub http: reqwest::Client,
	/// The automation engine: its BullMQ queue (`automation-queue`, shared
	/// with the TS worker during cutover) and the side effects a step has.
	pub engine: crate::engine::Engine,
	/// SSRF-safe client for customer webhook URLs (pins vetted addresses).
	pub webhook_http: &'static PinnedClient,
	/// `WEBHOOK_ENCRYPTION_KEY` codec, checked at boot. Fails closed.
	pub secrets: Arc<SecretCodec>,
	/// `/health` answers from this short cache.
	pub health: HealthCache,
}
