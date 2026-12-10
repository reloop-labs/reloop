//! Reloop upload service: stores images and attachments on S3-compatible
//! storage, served under `/api/upload`.
//!
//! Start here, then read `app.rs` for the route table.

mod access;
mod app;
mod config;
mod db;
mod errors;
mod models;
mod routes;
mod storage;
mod upload_key;

use std::sync::Arc;

use reloop_service::{
	auth::{AuthConfig, Authenticator},
	cache::Redis,
	middleware::rate_limit::RateLimit,
};

use crate::{
	app::{AppState, PREFIX},
	config::Config,
	storage::Storage,
};

/// Session cache TTL in seconds.
const SESSION_TTL: u64 = 5;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("upload");

	let config = Arc::new(Config::from_env());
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
	let state = AppState {
		storage: Storage::new(&config.s3),
		auth: Arc::new(auth),
		config: config.clone(),
		db,
		redis: redis.clone(),
	};

	// In the background, so the server comes up even when a dependency is down.
	tokio::spawn(startup_checks(state.clone()));

	let app =
		reloop_service::server::build(PREFIX, app::router(), RateLimit::from_env(redis), state);
	tracing::info!(
		"Upload Server is running on http://localhost:{}{PREFIX}",
		config.port
	);
	let served = reloop_service::server::serve(app, config.port).await;
	telemetry.shutdown().await;
	served
}

/// Connects to Redis and Postgres and prepares the bucket. Failures are
/// logged, not fatal; `/health` reports what is down.
async fn startup_checks(state: AppState) {
	let result = async {
		state.redis.ping().await?;
		tracing::info!("Redis connected");
		reloop_service::db::ping(&state.db).await?;
		tracing::info!("Postgres connected");
		db::ensure_schema(&state.db).await?;
		state.storage.ensure_public_bucket().await
	}
	.await;
	if let Err(error) = result {
		tracing::error!(error = %format!("{error:#}"), "Error during service initialization");
	}
}
