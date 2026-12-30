//! Reloop admin service: the platform-admin console API, live support chat
//! and operator Slack alerts, served under `/api/admin`.
//!
//! Start here, then read `app.rs` for the route table. Each route group is a
//! folder in `routes/`, NATS subscribers are in `subscribers/`.

mod app;
mod audit;
mod cache;
mod config;
mod errors;
mod extract;
mod health;
mod mime_attachments;
mod models;
mod origin_guard;
mod request_origin;
mod route_limit;
mod routes;
mod signup_welcome;
mod slack;
mod spam_risk;
mod state;
mod subscribers;
#[cfg(test)]
mod test_db;

use std::sync::Arc;

use axum::{Router, middleware::from_fn_with_state};
use reloop_service::{
	auth::{AuthConfig, Authenticator},
	bus::Bus,
	cache::Redis,
	middleware::rate_limit::RateLimit,
};

use crate::{
	app::PREFIX,
	config::{Config, SESSION_TTL},
	request_origin::build_allowed_origins,
	routes::support::hub::SupportHub,
	slack::Slack,
	state::AppState,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("admin");

	let config = Arc::new(Config::from_env());
	let state = build_state(config.clone())?;

	// In the background, so the server comes up even when a dependency is down.
	tokio::spawn(startup_checks(state.clone()));
	subscribers::spawn_all(&state);
	routes::abuse::retention::spawn(&state);

	let app = reloop_service::server::build(
		PREFIX,
		app_router(&state),
		RateLimit::from_env(state.redis.clone()),
		state,
	);
	tracing::info!(
		"Admin Service is running on http://localhost:{}{PREFIX} (base {}{PREFIX})",
		config.port,
		config.base_url
	);
	let served = reloop_service::server::serve(app, config.port).await;
	telemetry.shutdown().await;
	served
}

/// The route table behind the origin guard (CSRF) and credentialed CORS,
/// which run before any extractor.
pub fn app_router(state: &AppState) -> Router<AppState> {
	let origins = state.allowed_origins.clone();
	app::router()
		.layer(from_fn_with_state(
			origins.clone(),
			origin_guard::origin_guard,
		))
		.layer(from_fn_with_state(origins, origin_guard::cors))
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
	let http = reloop_service::http::client()?;
	Ok(AppState {
		auth: Arc::new(auth),
		cache: cache::open(&redis),
		bus: Bus::new(&config.nats_url),
		slack: Arc::new(Slack::new(http.clone(), &config)),
		http,
		health: Arc::new(health::cache()),
		allowed_origins: Arc::new(build_allowed_origins(
			&config.base_url,
			&config.console_base_url,
			&config.admin_allowed_origins,
		)),
		support: SupportHub::new(),
		config,
		db,
		redis,
	})
}

/// Connects to Redis, Postgres and NATS (`utils/loader.ts`). Failures are
/// logged, not fatal; `/health` reports what is down.
async fn startup_checks(state: AppState) {
	let result = async {
		state.redis.ping().await?;
		tracing::info!("Redis connected");
		reloop_service::db::ping(&state.db).await?;
		tracing::info!("Postgres connected");
		routes::emails::ensure_schema(&state.db).await?;
		state.bus.ping().await?;
		tracing::info!("NATS connected");
		anyhow::Ok(())
	}
	.await;
	if let Err(error) = result {
		tracing::error!(error = %format!("{error:#}"), "Error during service initialization");
	}
}
