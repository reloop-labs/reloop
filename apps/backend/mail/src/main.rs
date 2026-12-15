//! Reloop mail service: the send API (single, batch, resend), its guards,
//! quota and KumoMTA injection, and open/click tracking, served under
//! `/api/mail`.
//!
//! Start here, then read `app.rs` for the route table. Areas:
//! - `routes/send/` + `pipeline/`: the send endpoints and the controller
//!   that runs every step;
//! - `guards/`: outbound content guard, duplicate guard, send rate limits,
//!   steps 1-2b;
//! - `gates/`: credits, reputation, live DNS, domain-age cap (with
//!   `crates/reloop-send`);
//! - `compose/`: log row, template, attachments, MIME, KumoMTA, Sent copy,
//!   finalize;
//! - `tracking/`, `spam/`, `routes/track/`: tracking tokens, link rewriting,
//!   the open/click routes, the outbound spam scan;
//! - shared: `auth.rs` (`MailAuth`), `audit.rs`, `errors.rs`, `models.rs`,
//!   `addressparser.rs` (nodemailer's), `js.rs` (JS string semantics).

mod addressparser;
mod app;
mod audit;
mod auth;
mod compose;
mod config;
mod errors;
mod gates;
mod guards;
mod health;
mod js;
mod models;
mod pipeline;
mod routes;
mod spam;
mod state;
mod tracking;

use std::sync::Arc;

use reloop_service::{
	auth::{AuthConfig, Authenticator},
	bus::Bus,
	cache::Redis,
	middleware::rate_limit::RateLimit,
};

use crate::{
	app::PREFIX, compose::sent_folder::SentFolder, config::Config, state::AppState,
	tracking::engagement::GeoIp,
};

/// Session cache TTL in seconds (the TS auth plugin's `ttl: 5`).
const SESSION_TTL: u64 = 5;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("mail");

	let config = Arc::new(Config::from_env());
	// Logged, not fatal: the TS service started with the default too, and
	// refusing to boot would stop every send until the secret is set.
	if let Err(error) = config.check_secrets() {
		tracing::error!(%error, "insecure configuration");
	}
	let state = build_state(config.clone())?;

	// In the background, so the server comes up even when a dependency is down.
	tokio::spawn(startup_checks(state.clone()));

	let app = reloop_service::server::build(
		PREFIX,
		app::router(&state.redis),
		RateLimit::from_env(state.redis.clone()),
		state,
	);
	tracing::info!(
		"Mail Server is running on http://localhost:{}{PREFIX}",
		config.port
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
	let http = reloop_service::http::client()?;
	Ok(AppState {
		auth: Arc::new(auth),
		bus: Bus::new(&config.nats_url),
		health: Arc::new(health::cache()),
		geo: Arc::new(GeoIp::from_env()),
		sent_folder: Arc::new(SentFolder::new(&config, http.clone())),
		http,
		config,
		db,
		redis,
	})
}

/// `loader()`: Redis, Postgres, NATS. Failures are logged, not fatal;
/// `/health` reports what is down.
async fn startup_checks(state: AppState) {
	let result = async {
		state.redis.ping().await?;
		tracing::info!("Redis connected");
		reloop_service::db::ping(&state.db).await?;
		tracing::info!("Postgres connected");
		state.bus.ping().await?;
		tracing::info!("NATS connected");
		tracing::info!("Subscribers initialized");
		tracing::info!("Mail service loader initialized");
		anyhow::Ok(())
	}
	.await;
	if let Err(error) = result {
		tracing::error!(error = %format!("{error:#}"), "Error during mail service initialization");
	}
}
