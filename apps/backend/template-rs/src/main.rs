//! Reloop template service: email templates, their versions, test sends,
//! thumbnails and collaborative editing, served under `/api/template`.
//!
//! Start here, then read `app.rs` for the route table. Template and version
//! endpoints are in `routes/`, the Chromium renderer and thumbnails in
//! `render/`, the y-websocket server in `collab/`.

mod ai;
mod app;
mod audit;
mod collab;
mod config;
mod db;
mod doc_copy;
mod errors;
mod health;
mod models;
mod rate_limit;
mod render;
mod routes;
mod slug;
mod state;
mod test_send;
#[cfg(test)]
mod tests;
mod thumbnail_calls;
mod validate;
mod variables;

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
	let telemetry = reloop_service::telemetry::init("template");

	let config = Arc::new(Config::from_env());
	let state = build_state(config.clone())?;

	// In the background, so the server comes up even when a dependency is down.
	tokio::spawn(startup_checks(state.clone()));
	let render_task = render::spawn(&state, reloop_service::shutdown::wait());
	let collab_task = collab::spawn(state.clone(), reloop_service::shutdown::wait());

	let app = reloop_service::server::build(
		PREFIX,
		routes(&state),
		RateLimit::from_env(state.redis.clone()),
		state,
	);
	tracing::info!(
		"Template Service is running on http://localhost:{}{PREFIX} (base {}{PREFIX})",
		config.port,
		config.base_url
	);
	let served = reloop_service::server::serve(app, config.port).await;
	// Upgraded sockets outlive graceful shutdown: flush every open document.
	collab_task.await.ok();
	render_task.await.ok();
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
		health: Arc::new(health::cache()),
		collab: collab::Hub::from_config(&config.ws),
		render: render::Render::from_env(db.clone()),
		ai: ai::Ai::from_env()?,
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
	match result {
		Ok(()) => tracing::info!("Template service initialized"),
		Err(error) => {
			tracing::error!(error = %format!("{error:#}"), "Failed to initialize template service");
		}
	}
}
