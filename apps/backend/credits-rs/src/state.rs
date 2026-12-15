//! What every handler gets. `FromRef` lets a handler extract one field
//! (`State<PgPool>`, ...) and lets the auth extractors find the
//! `Authenticator`.

use std::sync::Arc;

use axum::extract::FromRef;
use reloop_service::{
	auth::Authenticator,
	bus::Bus,
	cache::{Redis, RedisCache},
};
use sqlx::PgPool;

use crate::{
	config::Config,
	health::HealthCache,
	polar::{PolarHttp, catalog::CatalogCache},
};

#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	pub auth: Arc<Authenticator>,
	pub db: PgPool,
	/// Raw connection: health, rate limits.
	pub redis: Redis,
	/// Lazy NATS client: subscribers and `usage.updated` / `quota.*`.
	pub bus: Bus,
	/// `/health` answers from this short cache.
	pub health: Arc<HealthCache>,
	/// The live Polar client (`PolarBilling`); `polar.enabled()` is
	/// `livePolarBilling.enabled`.
	pub polar: PolarHttp,
	/// Polar product catalog caches.
	pub catalog: Arc<CatalogCache>,
	/// `credits:`-prefixed Redis cache for webhook and bus-event dedupe
	/// (`idempotency::DedupeStore`).
	pub dedupe: RedisCache,
}
