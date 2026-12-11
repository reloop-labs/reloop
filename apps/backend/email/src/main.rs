//! Reloop email service: a NATS worker that renders and sends platform mail
//! (sign-in codes, invites, security, domain and billing notices). Its only
//! HTTP routes are `/`, `/agent-card.json` and `/health` under `/api/email`.
//!
//! Start here, then read `subscribers/mod.rs` for the events it handles and
//! `worker.rs` for how they are consumed.

mod app;
mod config;
mod db;
mod dedup;
mod dns_group;
mod errors;
mod format;
mod links;
mod models;
mod render;
mod routes;
mod subjects;
mod subscribers;
mod ua;
mod worker;

use std::sync::Arc;

use reloop_service::{
	bus::Bus,
	cache::Redis,
	health::CachedCheck,
	mail::{Mailer, MailerConfig},
	middleware::rate_limit::RateLimit,
};

use crate::{
	app::{AppState, PREFIX},
	config::{CACHE_PREFIX, CACHE_TTL, Config, HEALTH_CACHE_TTL},
	subscribers::Context,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("email");

	let config = Arc::new(Config::from_env());
	let redis = Redis::open(&config.redis_url)?;
	let mail_config = MailerConfig::from_env(&config.base_url);
	let mailer = Mailer::new(&mail_config)?;
	match mailer.unconfigured_reason() {
		None => tracing::info!("System email transport: {}", mailer.description()),
		Some(reason) => tracing::error!(error = reason, "System email is not deliverable"),
	}
	if mail_config.insecure_tls {
		tracing::warn!(
			"EMAIL_INSECURE_SKIP_TLS_VERIFY is on: system-mail TLS certificates are NOT verified (development only)"
		);
	}

	let ctx = Arc::new(Context {
		db: reloop_service::db::connect_lazy(&config.pg_url)?,
		cache: redis.cache(CACHE_PREFIX, CACHE_TTL),
		mailer: Arc::new(mailer),
		app_name: reloop_service::brand::app_name().to_string(),
		config: config.clone(),
	});
	let bus = Bus::new(&config.nats_url);
	// Subscribes in the background, retrying until NATS is up; `/health`
	// answers 503 meanwhile.
	let readiness = worker::start(bus.clone(), subscribers::routes(&ctx));

	let state = AppState {
		bus,
		readiness,
		health: CachedCheck::new(HEALTH_CACHE_TTL),
	};
	let app =
		reloop_service::server::build(PREFIX, app::router(), RateLimit::from_env(redis), state);
	tracing::info!(
		"Email Service is running on http://localhost:{}{PREFIX} (base {}{PREFIX})",
		config.port,
		config.base_url
	);
	let served = reloop_service::server::serve(app, config.port).await;
	telemetry.shutdown().await;
	served
}
