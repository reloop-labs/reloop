//! What every handler gets. Route modules build against this struct;
//! `FromRef` lets a handler extract a single field (`State<PgPool>`,
//! `State<Bus>`, ...) and lets the auth extractors find the `Authenticator`.

use std::sync::Arc;

use axum::extract::FromRef;
use reloop_service::{auth::Authenticator, bus::Bus, cache::Redis};
use sqlx::PgPool;

use crate::{config::Config, export::storage::ExportStorage, health::HealthCache};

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
	/// Where emailed exports are kept, under the private `exports/` prefix.
	pub storage: ExportStorage,
	/// `/health` answers from this short cache.
	pub health: HealthCache,
}
