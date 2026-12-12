//! Reloop contacts service: contacts, their properties, groups, channels and
//! suppressions, CSV exports and the public preference / unsubscribe pages'
//! API, served under `/api/contacts`.
//!
//! Start at `main.rs`, then `app.rs` and `routes/mod.rs` for the route table.
//! A library as well as a binary so tests and tools can build the router.

pub mod app;
pub mod config;
pub mod db;
pub mod errors;
pub mod export;
pub mod health;
pub mod models;
pub mod routes;
pub mod state;
pub mod subscribers;
pub mod validate;

use std::sync::Arc;

use reloop_service::{
	auth::{AuthConfig, Authenticator},
	bus::Bus,
	cache::Redis,
};

use crate::{config::Config, export::storage::ExportStorage, state::AppState};

/// Session cache TTL in seconds (the TS `createAuthPlugin({ ttl: 5 })`).
pub const SESSION_TTL: u64 = 5;

/// Builds the state. Connections are lazy: nothing here needs a dependency
/// to be up.
pub fn build_state(config: Arc<Config>) -> anyhow::Result<AppState> {
	let redis = Redis::open(&config.redis_url)?;
	let db = reloop_service::db::connect_lazy(&config.pg_url)?;
	// No internal secret: the TS service never accepted internal calls.
	let auth = Authenticator::new(
		AuthConfig {
			ttl: SESSION_TTL,
			..AuthConfig::new(config.base_url.clone())
		},
		&redis,
		db.clone(),
	)?;
	Ok(AppState {
		auth: Arc::new(auth),
		bus: Bus::new(&config.nats_url),
		storage: ExportStorage::new(&config.s3, config.s3_private_bucket.as_deref()),
		health: health::new_cache(),
		config,
		db,
		redis,
	})
}
