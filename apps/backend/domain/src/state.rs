//! What every handler gets. `FromRef` lets a handler extract one field
//! (`State<PgPool>`, ...) and lets the auth extractors find the
//! `Authenticator`.

use std::sync::Arc;

use axum::extract::FromRef;
use reloop_dns::{DnsResolver, verify::DnsVerifier};
use reloop_service::{
	auth::Authenticator,
	bus::Bus,
	cache::{Redis, RedisCache},
};
use reloop_webhook_delivery::secret::SecretCodec;
use sqlx::PgPool;

use crate::{config::Config, health::HealthCache, shared::dbl::DblChecker};

#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	pub auth: Arc<Authenticator>,
	pub db: PgPool,
	/// Raw connection: health, route limits (`rate-limit:mgmt:*`, unprefixed).
	pub redis: Redis,
	/// The TS `new RedisCache("domain", 86400)`: keys `domain:<key>`
	/// (check-recipient miss counters, Domain Connect state).
	pub cache: RedisCache,
	/// Lazy NATS client (domain events, `log.created`, `email.sent`, ...).
	pub bus: Bus,
	/// `/health` answers from this short cache.
	pub health: Arc<HealthCache>,
	/// `@reloop/dns/resolver`'s `resolver`: `DNS_RESOLVERS` (default
	/// 8.8.8.8, 8.8.4.4). Nameserver lookups, `_domainconnect` TXT.
	pub resolver: DnsResolver,
	/// Record checks (`@reloop/dns/verify-records`): verify fast path and the
	/// live send check.
	pub dns: Arc<DnsVerifier>,
	/// Spamhaus DBL lookups (`DNSBL_RESOLVERS`, `SPAMHAUS_DQS_KEY`).
	pub dbl: Arc<DblChecker>,
	/// `encryptSecretStrict` / `decryptSecretStrict` for SMTP relay passwords
	/// (`WEBHOOK_ENCRYPTION_KEY`).
	pub secrets: Arc<SecretCodec>,
}
