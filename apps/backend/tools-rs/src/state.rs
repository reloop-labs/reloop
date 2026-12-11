//! What every handler gets. `FromRef` lets a handler extract one field
//! (`State<DnsResolver>`, `State<Fanout>`, ...). Built once in `main.rs`;
//! every connection is lazy, so the service boots with Redis or NATS down.

use std::{sync::Arc, time::Duration};

use axum::extract::FromRef;
use reloop_dns::{DnsResolver, GlobalBudget};
use reloop_service::{
	bus::Bus,
	cache::{Redis, RedisCache},
	health::CachedCheck,
};
use reloop_webhook_delivery::http::PinnedClient;
use serde_json::Value;

use crate::{
	config::Config, config::limits::MAX_CONCURRENT_BATCH_JOBS, fanout::Fanout, jobs::BatchSlots,
};

/// `/health` answers from this for a few seconds (it is public).
pub type HealthCache = CachedCheck<Value>;

/// The `RedisCache("tools")` prefix: sessions, batch jobs and the result
/// cache live under `tools:<key>`. Rate-limit and budget keys are raw.
pub const CACHE_PREFIX: &str = "tools";

#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	/// Raw connection: per-IP limits, budgets, health.
	pub redis: Redis,
	/// `tools:`-prefixed view: deliverability sessions
	/// (`deliverability-test:<raw>`, `deliverability-test:test-<raw>`), batch
	/// jobs (`email-health-check:<token>`), cached results.
	pub cache: RedisCache,
	/// Public resolvers (1.1.1.1 / 8.8.8.8) with private answers dropped. Use
	/// it for every question about the internet.
	pub dns: DnsResolver,
	/// DNSBL zone queries only: `DNSBL_RESOLVERS` or the system resolver.
	/// Names must be `<subject>.<fixed zone>`; read `DnsResolver::system`.
	pub dnsbl: DnsblResolver,
	/// Global DNS budget (`TOOLS_DNS_QUERIES_PER_MINUTE`, fails open).
	pub dns_budget: GlobalBudget,
	/// Global Gemini spend ceiling (`TOOLS_GEMINI_DAILY_LIMIT`, fails closed).
	/// Not extractable on its own (same type as `dns_budget`).
	#[from_ref(skip)]
	pub gemini_budget: GlobalBudget,
	/// Result cache + request coalescing for the fan-out tools.
	pub fanout: Fanout,
	/// Batch health-check jobs running in this process (max 3).
	pub batch_slots: BatchSlots,
	/// SSRF-safe client for hosts named in DNS (BIMI logo / VMC, link
	/// probes): pinned to checked public IPs, ports 80/443, no redirects
	/// followed implicitly, capped body and time.
	pub http: &'static PinnedClient,
	/// Lazy NATS client (`kumomta.inbound_received` subscriber, phase 2).
	pub bus: Bus,
	pub health: HealthCache,
}

/// Newtype so `FromRef` can tell the DNSBL resolver from the public one.
#[derive(Clone)]
pub struct DnsblResolver(pub DnsResolver);

impl AppState {
	pub fn new(config: Arc<Config>) -> anyhow::Result<Self> {
		let redis = Redis::open(&config.redis_url)?;
		let dns_budget = GlobalBudget::dns(redis.clone(), config.dns_queries_per_minute);
		Ok(Self {
			cache: redis.cache(CACHE_PREFIX, 60),
			dns: DnsResolver::public(),
			dnsbl: DnsblResolver(DnsResolver::dnsbl(config.dnsbl_resolvers.as_deref())),
			gemini_budget: GlobalBudget::fail_closed(
				redis.clone(),
				"gemini-rewrite",
				config.gemini_daily_limit,
				86_400,
			),
			fanout: Fanout::new(redis.cache(CACHE_PREFIX, 60), dns_budget.clone()),
			dns_budget,
			batch_slots: BatchSlots::new(MAX_CONCURRENT_BATCH_JOBS),
			http: PinnedClient::shared(),
			bus: Bus::new(&config.nats_url),
			health: CachedCheck::new(Duration::from_secs(5)),
			redis,
			config,
		})
	}
}
