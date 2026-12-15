//! Reloop domain service: sending domains, their DNS records and
//! verification, Domain Connect, bring-your-own SMTP relays, and the
//! internal endpoints KumoMTA, Dovecot and Caddy call. Served under
//! `/api/domain`.
//!
//! Start here, then read `app.rs` for the route table. Layout:
//! - `routes/<group>/`: handlers, one file per endpoint, with the group's
//!   `db.rs` and `models.rs`;
//! - `shared/`: helpers several groups use (rows, record generation, DKIM
//!   keys, ownership, DBL, ...);
//! - `errors.rs` (every TS error factory), `audit.rs` (`auditLogHook`),
//!   `route_limit.rs` (`rateLimitPlugin`), `internal_secret.rs`,
//!   `extract.rs` (JSON / query extractors with `ApiError` rejections).
//!
//! The send gates log-incoming runs are in `reloop_send` (shared with the
//! mail service); DNS record checks in `reloop_dns::verify`.

mod app;
mod audit;
mod config;
mod errors;
mod extract;
mod health;
mod internal_secret;
mod route_limit;
mod routes;
mod shared;
mod state;
#[cfg(test)]
mod test_support;

use std::sync::Arc;

use reloop_dns::{
	DnsResolver, ResolverSettings,
	name::{DEFAULT_DNS_RESOLVERS, parse_resolvers},
	verify::DnsVerifier,
};
use reloop_service::{
	auth::{AuthConfig, Authenticator},
	bus::Bus,
	cache::Redis,
	middleware::rate_limit::RateLimit,
};
use reloop_webhook_delivery::secret::SecretCodec;

use crate::{
	app::{PER_IP_EXEMPT_PATHS, PREFIX},
	config::Config,
	shared::dbl::DblChecker,
	state::AppState,
};

/// Session cache TTL in seconds (the TS auth plugin's `ttl: 5`).
const SESSION_TTL: u64 = 5;
/// `new RedisCache("domain", 86400)`.
const CACHE_PREFIX: &str = "domain";
const CACHE_TTL_SECONDS: u64 = 86_400;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("domain");

	let config = Arc::new(Config::from_env());
	let state = build_state(config.clone())?;

	// In the background, so the server comes up even when a dependency is down.
	tokio::spawn(startup_checks(state.clone()));

	let limiter =
		RateLimit::from_env_with_per_ip_exempt_paths(state.redis.clone(), &PER_IP_EXEMPT_PATHS);
	let app = reloop_service::server::build(
		PREFIX,
		reloop_service::middleware::idempotency::Idempotency::new(&state.redis)
			.layer(app::router()),
		limiter,
		state,
	);
	tracing::info!(
		"Domain Service is running on http://localhost:{}{PREFIX} (base {}{PREFIX})",
		config.port,
		config.base_url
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
	let servers = parse_resolvers(
		std::env::var("DNS_RESOLVERS").ok().as_deref(),
		DEFAULT_DNS_RESOLVERS,
	);
	let production = config.is_production();
	Ok(AppState {
		auth: Arc::new(auth),
		bus: Bus::new(&config.nats_url),
		health: Arc::new(health::cache()),
		cache: redis.cache(CACHE_PREFIX, CACHE_TTL_SECONDS),
		resolver: DnsResolver::with_servers(&servers, ResolverSettings::default()),
		dns: Arc::new(DnsVerifier::from_env(production)),
		dbl: Arc::new(DblChecker::from_env(production)),
		secrets: Arc::new(SecretCodec::from_env()),
		config,
		db,
		redis,
	})
}

/// Connects to Redis, Postgres and NATS (the TS `loader`). Failures are
/// logged, not fatal; `/health` reports what is down.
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
