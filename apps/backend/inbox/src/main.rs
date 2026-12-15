//! Reloop inbox service, served under `/api/inbox`: agent mailboxes over the
//! Dovecot mail store (threads, messages, labels, notes, drafts), sends and
//! replies through the mail service, scheduled sends (the `pending-outbound`
//! cron), AI compose, the live `/v1/ws` socket and Dovecot's
//! `/internal/mail-events` hook.
//!
//! Start here, then read `app.rs` for the route table. Each route group is a
//! folder in `routes/`; the mail store is `mailstore/`.

mod app;
mod attachment_response;
mod attachments;
mod config;
mod cron;
mod de;
mod deliverability_tester;
mod errors;
mod extract;
mod health;
mod inbound_attachment_content;
mod inbox_quota;
mod js;
mod mail_send;
mod mailstore;
mod models;
mod outbound_attachments;
mod pending_send;
mod rooms;
mod routes;
mod scope;
mod state;

use std::sync::Arc;

use reloop_service::{
	auth::{AuthConfig, Authenticator},
	bus::Bus,
	cache::Redis,
	middleware::{idempotency::Idempotency, rate_limit::RateLimit},
};

use crate::{
	config::{
		Config, IDEMPOTENCY_EXCLUDED_SUFFIXES, KUMOMTA_INBOUND_STREAM, KUMOMTA_INBOUND_SUBJECTS,
		PREFIX, SESSION_TTL,
	},
	mailstore::Mailstore,
	rooms::Rooms,
	routes::ws::WsState,
	state::AppState,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("inbox");

	let config = Arc::new(Config::from_env());
	let state = build_state(config.clone())?;

	// In the background, so the server comes up even when a dependency is down.
	tokio::spawn(startup_checks(state.clone()));
	cron::spawn(state.clone());

	let app = service(state);
	tracing::info!(
		"Inbox Service running on http://localhost:{}{PREFIX} (base {}{PREFIX})",
		config.port,
		config.base_url
	);
	let served = reloop_service::server::serve(app, config.port).await;
	telemetry.shutdown().await;
	served
}

/// The full service: routes, `Idempotency-Key` on POSTs (the TS root app's
/// `idempotencyPlugin`, same Redis records; webhook create is excluded, it
/// returns its signing secret) and the shared middleware (secure headers,
/// rate limits, User-Agent, request log).
pub fn service(state: AppState) -> axum::Router {
	let routes = Idempotency::new(&state.redis)
		.exclude_path_suffixes(IDEMPOTENCY_EXCLUDED_SUFFIXES)
		.layer(app::router());
	reloop_service::server::build(
		PREFIX,
		routes,
		RateLimit::from_env(state.redis.clone()),
		state,
	)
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
		bus: Bus::new(&config.nats_url),
		mailstore: Arc::new(Mailstore::new(&config, http.clone())),
		rooms: Rooms::new(),
		ws: WsState::new(&config),
		health: Arc::new(health::cache()),
		http,
		config,
		db,
		redis,
	})
}

/// `utils/loader.ts`: connects to Redis, Postgres and NATS and makes sure the
/// `kumomta-inbound` JetStream stream exists. Failures are logged, not fatal;
/// `/health` reports what is down.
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
			.ensure_stream(KUMOMTA_INBOUND_STREAM, KUMOMTA_INBOUND_SUBJECTS)
			.await?;
		tracing::info!("kumomta-inbound JetStream ready");
		tracing::info!("Inbox service loader initialized");
		anyhow::Ok(())
	}
	.await;
	if let Err(error) = result {
		tracing::error!(error = %format!("{error:#}"), "Error during inbox service initialization");
	}
}
