//! What every handler gets. Route modules (including `test_events` and
//! `listen`) build against this struct; `FromRef` lets a handler extract a
//! single field (`State<PgPool>`, `State<Bus>`, ...) and lets the auth
//! extractors find the `Authenticator`.

use std::sync::Arc;

use axum::extract::FromRef;
use reloop_service::{auth::Authenticator, bus::Bus, cache::Redis, sse::SseStreams};
use reloop_webhook_delivery::{http::PinnedClient, secret::SecretCodec};
use sqlx::PgPool;

use crate::{config::Config, health::HealthCache};

#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	pub auth: Arc<Authenticator>,
	pub db: PgPool,
	/// One lazy, reconnecting Redis connection (health checks, listen
	/// presence keys).
	pub redis: Redis,
	/// Lazy NATS client: `webhook.triggered`, `webhook.delivery.enqueue`,
	/// `log.created` and the listen relay subjects.
	pub bus: Bus,
	/// SSRF-safe client for requests to customer URLs (test sends). Pins the
	/// connection to the addresses it checked.
	pub http: &'static PinnedClient,
	/// `WEBHOOK_ENCRYPTION_KEY` codec, read once at boot. Fails closed.
	pub secrets: Arc<SecretCodec>,
	/// `/health` answers from this short cache.
	pub health: HealthCache,
	/// Open `listen` SSE streams, capped per organization and per user
	/// (`crate::listen::listen_stream_limits`).
	pub listen_streams: Arc<SseStreams>,
}
