//! What every handler gets. `FromRef` lets a handler extract one field
//! (`State<PgPool>`, ...) and lets the auth extractors find the
//! `Authenticator`.
//!
//! Clients that belong to one area live in its module and are built from
//! [`Config`] in `main.rs::build_state`: [`GeoIp`] (tracking) and
//! [`SentFolder`] (compose).

use std::sync::Arc;

use axum::extract::FromRef;
use reloop_service::{auth::Authenticator, bus::Bus, cache::Redis};
use sqlx::PgPool;

use crate::{
	compose::sent_folder::SentFolder, config::Config, health::HealthCache,
	tracking::engagement::GeoIp,
};

#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	pub auth: Arc<Authenticator>,
	pub db: PgPool,
	/// Raw-key Redis (`RedisCache("mail")` in TS: `increment`, `expire`,
	/// `ttl` use raw keys): send rate limits (`rl:send:*`), duplicate guard
	/// (`dup:send:*`), health.
	pub redis: Redis,
	/// Lazy NATS client: `email.*`, `abuse.suspected`, `log.created`.
	pub bus: Bus,
	/// `/health` answers from this short cache.
	pub health: Arc<HealthCache>,
	/// Outbound HTTP (`reloop_service::http::client()`): KumoMTA inject,
	/// the upload service, Rspamd. Public attachment URLs go through
	/// `reloop_webhook_delivery::http::PinnedClient` instead (SSRF guard).
	pub http: reqwest::Client,
	/// GeoIP reader for open/click locations (`GEOIP_DB_PATH`).
	pub geo: Arc<GeoIp>,
	/// Files the sender's copy in their mailbox's Sent folder (Dovecot).
	pub sent_folder: Arc<SentFolder>,
}
