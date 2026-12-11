//! Reloop workflow service, served under `/api/workflow`. Three subsystems
//! share the process:
//!
//! - **Automations** (`routes/`, `graph/`, `engine/`): the HTTP API for
//!   automations, enrollments, metrics and custom events, and the engine that
//!   runs steps on the `automation-queue` BullMQ queue.
//! - **Platform webhooks** (`webhooks/`): bus events → deliveries, and the
//!   `webhook-delivery-queue` worker.
//! - **Domain verification** (`domain_verification/`): DNS checks on the
//!   `workflow-queue` worker.
//!
//! The queues keep the TS names, job names, ids, data and options, so TS and
//! Rust workers share them during cutover with nothing to drain.
//!
//! Start here, then read `app.rs` for the route table.

mod access;
mod app;
mod audit;
mod config;
mod contact;
mod custom_event;
mod db;
mod domain_verification;
mod engine;
mod errors;
mod graph;
mod health;
#[cfg(test)]
mod http_tests;
mod js;
mod models;
mod routes;
mod state;
mod validate;
mod webhooks;

use std::sync::Arc;

use reloop_service::{
	auth::{AuthConfig, Authenticator},
	bus::Bus,
	cache::Redis,
	middleware::{idempotency::Idempotency, rate_limit::RateLimit},
};
use reloop_webhook_delivery::{http::PinnedClient, secret::SecretCodec};

use crate::{
	config::{Config, PREFIX, SESSION_TTL},
	state::AppState,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("workflow");

	// Webhook delivery decrypts each endpoint's signing secret. Fail the
	// deploy, not every delivery, when WEBHOOK_ENCRYPTION_KEY is missing or
	// malformed (TS `assertSecretEncryptionConfigured`).
	let secrets = SecretCodec::from_env();
	secrets.assert_configured()?;

	let config = Arc::new(Config::from_env());
	let state = build_state(config.clone(), secrets)?;

	// In the background, so the server comes up even when a dependency is down.
	tokio::spawn(startup_checks(state.clone()));
	let automations = engine::spawn(state.clone(), reloop_service::shutdown::wait());
	let webhooks = webhooks::spawn(state.clone(), reloop_service::shutdown::wait());
	let domains = domain_verification::spawn(state.clone(), reloop_service::shutdown::wait());

	let app = service(state);
	tracing::info!(
		"Workflow Server is running on http://localhost:{}{PREFIX} (base {}{PREFIX})",
		config.port,
		config.base_url
	);
	let served = reloop_service::server::serve(app, config.port).await;
	// Lets in-flight steps, deliveries and checks finish (bounded grace;
	// anything cut off is retried and replays idempotently).
	tokio::join!(automations.join(), webhooks.join(), domains.join());
	telemetry.shutdown().await;
	served
}

/// The full service: routes, `Idempotency-Key` on POSTs (the TS root app's
/// `idempotencyPlugin`, same Redis records) and the shared middleware.
pub fn service(state: AppState) -> axum::Router {
	let routes = Idempotency::new(&state.redis).layer(app::router());
	reloop_service::server::build(
		PREFIX,
		routes,
		RateLimit::from_env(state.redis.clone()),
		state,
	)
}

/// Connections are lazy: nothing here needs a dependency to be up.
pub fn build_state(config: Arc<Config>, secrets: SecretCodec) -> anyhow::Result<AppState> {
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
	let engine = engine::Engine::new(engine::EngineConfig {
		redis_url: config.redis_url.clone(),
		base_url: config.base_url.clone(),
		internal_secret: config.internal_secret.clone(),
		http: http.clone(),
	});
	Ok(AppState {
		auth: Arc::new(auth),
		bus: Bus::new(&config.nats_url),
		http,
		engine,
		webhook_http: PinnedClient::shared(),
		secrets: Arc::new(secrets),
		health: health::cache(),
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
		tracing::info!("Postgres connected");
		state.bus.ping().await?;
		tracing::info!("NATS connected");
		anyhow::Ok(())
	}
	.await;
	if let Err(error) = result {
		tracing::error!(error = %format!("{error:#}"), "Error during service initialization");
	}
}
