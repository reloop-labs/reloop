//! Reloop logs service: audit logs, email logs, delivery stats, engagement
//! and live email updates over WebSocket, served under `/api/logs`. It also
//! ingests audit and delivery events from NATS and runs the log crons.
//!
//! Start here, then read `app.rs` for the route table and `ingest/mod.rs`
//! for the subscribers and crons.

mod app;
mod config;
mod contact_history;
mod db;
mod email_status;
mod engagement;
mod engagement_score;
mod errors;
mod ingest;
mod js;
mod live;
mod models;
mod routes;
mod scope;
mod send_origin;
#[cfg(test)]
mod tests;
mod validate;

use std::sync::Arc;

use reloop_service::{
	auth::{AuthConfig, Authenticator, keys::SESSION_CACHE_REDIS_PREFIX},
	bus::Bus,
	cache::Redis,
	middleware::rate_limit::RateLimit,
};

use crate::{
	app::{AppState, PREFIX},
	config::Config,
	live::LiveHub,
	routes::landing::{CachedCheck, HEALTH_CACHE_TTL},
};

/// Session cache TTL in seconds.
const SESSION_TTL: u64 = 5;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("logs");

	let config = Arc::new(Config::from_env());
	let state = build_state(config.clone())?;

	// In the background, so the server comes up even when a dependency is
	// down; subscribers connect and retry on their own.
	tokio::spawn(startup_checks(state.clone()));
	ingest::start(ingest::IngestContext::from(&state));

	let app = reloop_service::server::build(
		PREFIX,
		app::router(),
		RateLimit::from_env(state.redis.clone()),
		state,
	);
	tracing::info!(
		"Logs Service is running on http://localhost:{}{PREFIX} (base {}{PREFIX})",
		config.port,
		config.base_url
	);
	let served = reloop_service::server::serve(app, config.port).await;
	telemetry.shutdown().await;
	served
}

/// Connections are lazy: nothing here needs a dependency to be up.
pub fn build_state(config: Arc<Config>) -> anyhow::Result<AppState> {
	let redis = Redis::open(&config.redis_url)?;
	let db = reloop_service::db::connect_lazy(&config.pg_url)?;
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
		credential_cache: redis.cache(SESSION_CACHE_REDIS_PREFIX, SESSION_TTL),
		bus: Bus::new(&config.nats_url),
		live: LiveHub::default(),
		health: CachedCheck::new(HEALTH_CACHE_TTL),
		config,
		db,
		redis,
	})
}

/// Connects to Redis, Postgres and NATS. Failures are logged, not fatal;
/// `/health` reports what is down.
async fn startup_checks(state: AppState) {
	let result = async {
		state.redis.ping().await?;
		tracing::info!("Redis connected");
		reloop_service::db::ping(&state.db).await?;
		tracing::info!("Postgres health check passed");
		state.bus.ping().await?;
		tracing::info!("NATS connected");
		anyhow::Ok(())
	}
	.await;
	if let Err(error) = result {
		tracing::error!(error = %format!("{error:#}"), "Error during service initialization");
	}
}
