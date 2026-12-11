//! Reloop tools service: public, anonymous deliverability and DNS tools,
//! served under `/api/tools`.
//!
//! Start here, then read `app.rs` for the route table and the middleware
//! stack, then `routes/tools/<tool>.rs` for an endpoint. Shared pieces:
//! `limits.rs` (per-IP tiers), `fanout.rs` (result cache + coalescing +
//! DNS budget), `jobs.rs` (batch slots), `middleware.rs` (CORS, UA, inject
//! guard). DNS goes through `reloop_dns`, outbound HTTP through
//! `reloop_webhook_delivery::http::PinnedClient`.

// Phase 0 ships shared helpers (errors, limits, fanout, batch slots, budgets)
// before the tools that use them. Remove once every route is ported.
#![allow(dead_code)]

mod app;
mod config;
mod errors;
mod fanout;
mod jobs;
mod limits;
mod middleware;
mod routes;
mod state;

use std::sync::Arc;

use reloop_service::middleware::rate_limit::RateLimit;

use crate::{app::PREFIX, config::Config, state::AppState};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("tools");

	let config = Arc::new(Config::from_env());
	let state = AppState::new(config.clone())?;

	// In the background, so the server comes up even when a dependency is down.
	tokio::spawn(startup_checks(state.clone()));
	// Inbox tester mail from KumoMTA (retries in the background while NATS is down).
	routes::tools::deliverability_test::subscriber::start(state.clone());

	let app = app::build(state.clone(), RateLimit::from_env(state.redis.clone()));
	tracing::info!(
		"Tools Service is running on http://localhost:{}{PREFIX} (base {}{PREFIX})",
		config.port,
		config.base_url
	);
	let served = reloop_service::server::serve(app, config.port).await;
	telemetry.shutdown().await;
	served
}

/// Parses the disposable catalogue and checks Redis and NATS. Failures are
/// logged, not fatal: limits fail open without Redis, and only the inbox
/// tester needs NATS.
async fn startup_checks(state: AppState) {
	let (domains, wildcards) = tokio::task::spawn_blocking(email_validation::warm_catalogue)
		.await
		.unwrap_or_default();
	tracing::info!(domains, wildcards, "Disposable catalogue loaded");

	if let Err(error) = state.redis.ping().await {
		tracing::error!(error = %format!("{error:#}"), "Redis unavailable - rate limiting will fail open");
	} else {
		tracing::info!("Redis connected");
	}
	if let Err(error) = state.bus.ping().await {
		tracing::warn!(error = %format!("{error:#}"), "NATS unavailable for tools service");
	} else {
		tracing::info!("NATS connected");
	}
}
