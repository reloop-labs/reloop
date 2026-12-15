//! Reloop credits service: plans, credit balances, usage metering and
//! Polar billing, served under `/api/credits`.
//!
//! Start here, then read `app.rs` for the route table. Two areas:
//! - billing: `polar/` (client, catalog, webhooks), `org_billing.rs`
//!   (billing rows, Polar customers, credit packs), `routes/billing/`,
//!   `routes/webhooks/`;
//! - credits: `routes/credits/`, `subscribers/` (NATS), `receive_charge.rs`
//!   and `usage_events.rs` (what follows a charge).
//!
//! Period math, plan changes and the pricing catalog are shared with the
//! send path in `reloop_service::{billing, org_plan, pricing}`.

mod app;
mod billing_access;
mod config;
mod db;
mod errors;
mod health;
mod idempotency;
mod models;
mod org_billing;
mod polar;
mod receive_charge;
mod routes;
mod state;
mod subscribers;
#[cfg(test)]
mod test_support;
mod usage_events;
mod validate;

use std::sync::Arc;

use reloop_service::{
	auth::{AuthConfig, Authenticator},
	bus::Bus,
	cache::Redis,
	middleware::rate_limit::RateLimit,
};

use crate::{
	app::PREFIX,
	config::Config,
	idempotency::{REDIS_DEFAULT_TTL_SECONDS, REDIS_PREFIX},
	polar::{PolarHttp, catalog::CatalogCache},
	state::AppState,
};

/// Session cache TTL in seconds (the TS auth plugin's `ttl: 5`).
const SESSION_TTL: u64 = 5;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("credits");

	let config = Arc::new(Config::from_env());
	let state = build_state(config.clone())?;

	// In the background, so the server comes up even when a dependency is down.
	tokio::spawn(startup_checks(state.clone()));
	subscribers::spawn(&state);

	let app = reloop_service::server::build(
		PREFIX,
		app::router(),
		RateLimit::from_env(state.redis.clone()),
		state,
	);
	tracing::info!(
		"Credits Service is running on http://localhost:{}{PREFIX} (base {}{PREFIX})",
		config.port,
		config.base_url
	);
	tracing::info!(
		polar_env = %polar::webhook::polar_env_snapshot(&config),
		"Polar billing env"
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
			internal_secret: Some(config.internal_secret.clone()),
			..AuthConfig::new(config.base_url.clone())
		},
		&redis,
		db.clone(),
	)?;
	Ok(AppState {
		auth: Arc::new(auth),
		bus: Bus::new(&config.nats_url),
		health: Arc::new(health::cache()),
		polar: PolarHttp::new(&config, reloop_service::http::client()?),
		catalog: Arc::new(CatalogCache::default()),
		dedupe: redis.cache(REDIS_PREFIX, REDIS_DEFAULT_TTL_SECONDS),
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
		tracing::info!("NATS connected in Credits Service");
		anyhow::Ok(())
	}
	.await;
	if let Err(error) = result {
		tracing::error!(error = %format!("{error:#}"), "Failed to initialize credits service");
	}
}
