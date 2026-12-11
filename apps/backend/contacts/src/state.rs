//! What every handler gets. Route modules build against this struct;
//! `FromRef` lets a handler extract a single field (`State<PgPool>`,
//! `State<Bus>`, ...) and lets the auth extractors find the `Authenticator`.

use std::sync::Arc;

use axum::extract::FromRef;
use reloop_service::{auth::Authenticator, bus::Bus, cache::Redis, s3::S3Storage};
use sqlx::PgPool;

use crate::{config::Config, health::HealthCache};

#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	pub auth: Arc<Authenticator>,
	pub db: PgPool,
	/// One lazy, reconnecting Redis connection: health checks, route limits,
	/// export locks and export records.
	pub redis: Redis,
	/// Lazy NATS client: `contact.*`, `contact_group.*`, `log.created`,
	/// `contact.export_ready`.
	pub bus: Bus,
	/// The private `exports/` prefix of the shared bucket (emailed exports).
	pub storage: S3Storage,
	/// `/health` answers from this short cache.
	pub health: HealthCache,
}
