//! Reloop webhook service: an organization's webhook endpoints (create,
//! list, update, delete), their signing secrets (reveal, rotate), delivery
//! history and replays, manual triggers, test events and the
//! `reloop webhooks listen` relay, served under `/api/webhook`.
//!
//! The control plane only: dispatching events and delivering them is done by
//! `workflow`. This service hands work over through NATS
//! (`webhook.triggered`, `webhook.delivery.enqueue`).
//!
//! Start here, then read `app.rs` for the route table.

mod app;
mod audit;
mod config;
mod db;
mod errors;
mod events;
mod health;
mod listen;
mod models;
mod privileged;
mod routes;
mod state;
#[cfg(test)]
mod tests;
mod validate;

use std::sync::Arc;

use reloop_service::{
	auth::{AuthConfig, Authenticator},
	bus::{Bus, events as bus_events},
	cache::Redis,
	middleware::{idempotency::Idempotency, rate_limit::RateLimit},
	sse::SseStreams,
};
use reloop_webhook_delivery::{http::PinnedClient, secret::SecretCodec};

use crate::{
	config::{Config, PREFIX, SESSION_TTL},
	state::AppState,
};

/// JetStream stream workflow consumes `webhook.delivery.enqueue` from
/// (`WEBHOOK_DELIVERY_ENQUEUE_STREAM`), deduplicating on `Nats-Msg-Id`.
pub const WEBHOOK_DELIVERY_ENQUEUE_STREAM: &str = "webhook-delivery-enqueue";

/// Create and rotate return the signing secret; never cache it in Redis.
pub const IDEMPOTENCY_EXCLUDED_SUFFIXES: [&str; 2] = ["/webhook/v1", "/rotate-secret"];

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("webhook");

	// Fail the deploy, not the first webhook write, when secrets can't be
	// encrypted (missing or malformed WEBHOOK_ENCRYPTION_KEY).
	let secrets = SecretCodec::from_env();
	secrets.assert_configured()?;

	let config = Arc::new(Config::from_env());
	let state = build_state(config.clone(), secrets)?;

	// In the background, so the server comes up even when a dependency is down.
	tokio::spawn(startup_checks(state.clone()));

	let app = service(state);
	tracing::info!(
		"Webhook Service is running on http://localhost:{}{PREFIX} (base {}{PREFIX})",
		config.port,
		config.base_url
	);
	let served = reloop_service::server::serve(app, config.port).await;
	telemetry.shutdown().await;
	served
}

/// The full service: routes, idempotency and the shared middleware.
pub fn service(state: AppState) -> axum::Router {
	let routes = Idempotency::new(&state.redis)
		.exclude_path_suffixes(&IDEMPOTENCY_EXCLUDED_SUFFIXES)
		.layer(app::router());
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
		http: PinnedClient::shared(),
		secrets: Arc::new(secrets),
		health: health::new_cache(),
		listen_streams: SseStreams::new(listen::listen_stream_limits()),
		config,
		db,
		redis,
	})
}

/// Connects to Redis, Postgres and NATS, and declares the enqueue stream
/// (left alone when workflow already created it). Failures are logged, not
/// fatal; `/health` reports what is down.
async fn startup_checks(state: AppState) {
	let result = async {
		state.redis.ping().await?;
		tracing::info!("Redis connected");
		reloop_service::db::ping(&state.db).await?;
		tracing::info!("Postgres connected");
		state.bus.ping().await?;
		tracing::info!("NATS connected");
		state
			.bus
			.ensure_stream(
				WEBHOOK_DELIVERY_ENQUEUE_STREAM,
				&[bus_events::WEBHOOK_DELIVERY_ENQUEUE],
			)
			.await?;
		anyhow::Ok(())
	}
	.await;
	if let Err(error) = result {
		tracing::error!(error = %format!("{error:#}"), "Error during service initialization");
	}
}
