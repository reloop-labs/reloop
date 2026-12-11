//! Reloop campaigns service: broadcast campaigns (create, schedule, send,
//! cancel), their recipients and engagement stats, served under
//! `/api/campaigns`.
//!
//! Start here, then read `app.rs` for the route table. The HTTP surface is
//! in `routes/`; the send engine (jobs, snapshot, send loop, mail client,
//! NATS subscribers) in `engine/`.

mod app;
mod audit;
mod config;
mod db;
mod engine;
mod errors;
mod health;
mod models;
mod routes;
mod scope;
mod state;
#[cfg(test)]
mod tests;
mod validate;

use std::sync::Arc;

use reloop_service::{
	auth::{AuthConfig, Authenticator},
	bus::Bus,
	cache::Redis,
	middleware::{idempotency::Idempotency, rate_limit::RateLimit},
};

use crate::{app::PREFIX, config::Config, state::AppState};

/// Session cache TTL in seconds (the TS auth plugin's `ttl: 5`).
const SESSION_TTL: u64 = 5;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("campaigns");

	let config = Arc::new(Config::from_env());
	let state = build_state(config.clone())?;

	// In the background, so the server comes up even when a dependency is down.
	tokio::spawn(startup_checks(state.clone()));
	let workers = engine::spawn_workers(state.clone(), reloop_service::shutdown::wait()).await;

	let app = reloop_service::server::build(
		PREFIX,
		routes(&state),
		RateLimit::from_env(state.redis.clone()),
		state,
	);
	tracing::info!(
		"Campaigns Service is running on http://localhost:{}{PREFIX} (base {}{PREFIX})",
		config.port,
		config.base_url
	);
	let served = reloop_service::server::serve(app, config.port).await;
	// Lets in-flight sends finish (they are safe to rerun if cut off).
	workers.join().await;
	telemetry.shutdown().await;
	served
}

/// The route table with `Idempotency-Key` support on its POSTs, as the TS
/// service's global `idempotencyPlugin` (same Redis records).
pub fn routes(state: &AppState) -> axum::Router<AppState> {
	Idempotency::new(&state.redis)
		.max_body_bytes(validate::LARGE_BODY_LIMIT)
		.layer(app::router())
}

/// Connections are lazy: nothing here needs a dependency to be up.
pub fn build_state(config: Arc<Config>) -> anyhow::Result<AppState> {
	let redis = Redis::open(&config.redis_url)?;
	let db = reloop_service::db::connect_lazy(&config.pg_url)?;
	let auth = Authenticator::new(
		AuthConfig {
			ttl: SESSION_TTL,
			internal_secret: Some(config.internal_secret.clone()),
			..AuthConfig::new(config.base_url.clone())
		},
		&redis,
		db.clone(),
	)?;
	Ok(AppState {
		auth: Arc::new(auth),
		bus: Bus::new(&config.nats_url),
		http: reloop_service::http::client()?,
		jobs: engine::queue::CampaignQueue::new(&config.redis_url, redis.clone()),
		health: Arc::new(health::cache()),
		config,
		db,
		redis,
	})
}

/// Connects to Postgres, Redis and NATS. Failures are logged, not fatal;
/// `/health` reports what is down.
async fn startup_checks(state: AppState) {
	let result = async {
		reloop_service::db::ping(&state.db).await?;
		tracing::info!("Database connection verified");
		state.redis.ping().await?;
		tracing::info!("Redis connected");
		state.bus.ping().await?;
		tracing::info!("NATS connected");
		anyhow::Ok(())
	}
	.await;
	if let Err(error) = result {
		tracing::error!(error = %format!("{error:#}"), "Failed to initialize campaigns service");
	}
}
