//! Environment configuration and limits. Names and defaults are the ones
//! `apps/backend/tools/src/tools.config.ts` uses, so existing `.env` files
//! keep working.

use reloop_service::config::{env_opt, env_or, env_parse, sanitize_internal_secret};

pub struct Config {
	pub port: u16,
	pub redis_url: String,
	pub nats_url: String,
	pub base_url: String,
	/// `TESTER_EMAIL`: `user@domain`; test addresses become `user+<token>@domain`.
	pub tester_email: String,
	/// `TESTER_DOMAIN`: used when `TESTER_EMAIL` is unset (`<token>@domain`).
	pub tester_domain: String,
	pub node_env: String,
	/// Never logged or echoed.
	pub gemini_api_key: Option<String>,
	/// Spamhaus Data Query Service key. Never logged (it is part of DNS names).
	pub spamhaus_dqs_key: Option<String>,
	/// Comma-separated DNSBL resolvers; unset uses the system resolver.
	pub dnsbl_resolvers: Option<String>,
	/// `RELOOP_INTERNAL_SECRET`, with known public defaults dropped outside
	/// explicit development (internal callers then get no exemption).
	pub internal_secret: Option<String>,
	/// Global Gemini rewrite calls per UTC day (spend ceiling, fails closed).
	pub gemini_daily_limit: i64,
	/// Global outbound DNS queries the anonymous tools may trigger per minute.
	pub dns_queries_per_minute: i64,
}

impl Config {
	pub fn from_env() -> Self {
		Self {
			port: env_parse("PORT", 8026),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
			base_url: env_or("BASE_URL", "https://local.reloop.sh"),
			tester_email: env_or("TESTER_EMAIL", ""),
			tester_domain: env_or("TESTER_DOMAIN", ""),
			node_env: env_or("NODE_ENV", "development"),
			gemini_api_key: env_opt("TOOLS_GEMINI_API_KEY"),
			spamhaus_dqs_key: env_opt("SPAMHAUS_DQS_KEY"),
			dnsbl_resolvers: env_opt("DNSBL_RESOLVERS"),
			internal_secret: sanitize_internal_secret(env_opt("RELOOP_INTERNAL_SECRET")),
			gemini_daily_limit: env_parse("TOOLS_GEMINI_DAILY_LIMIT", 500),
			dns_queries_per_minute: env_parse("TOOLS_DNS_QUERIES_PER_MINUTE", 20_000),
		}
	}
}

/// `toolsConfig.constants`.
pub mod limits {
	/// Longest accepted address / domain input.
	pub const MAX_INPUT_LENGTH: usize = 400;
	pub const RATE_LIMIT_MAX: i64 = 60;
	pub const RATE_LIMIT_WINDOW_SECONDS: i64 = 60;
	pub const HEAVY_RATE_LIMIT_MAX: i64 = 10;
	pub const POLL_RATE_LIMIT_MAX: i64 = 120;
	pub const INJECT_RATE_LIMIT_MAX: i64 = 20;
	/// Anonymous inject body cap; trusted internal callers get the larger one.
	pub const MAX_INJECT_BYTES: usize = 1024 * 1024;
	pub const MAX_INTERNAL_INJECT_BYTES: usize = 10 * 1024 * 1024;
	/// Hard cap for any request body (inject, internal).
	pub const MAX_REQUEST_BODY_BYTES: usize = 11 * 1024 * 1024;
	/// Batch jobs running at once in this process, across all callers.
	pub const MAX_CONCURRENT_BATCH_JOBS: usize = 3;
	pub const TEST_SESSION_TTL_SECONDS: u64 = 86_400;
	pub const MAX_SESSIONS_PER_IP_PER_HOUR: i64 = 30;
	pub const MAX_BATCH_ADDRESSES: usize = 1000;
	pub const MAX_BATCH_CSV_BYTES: usize = 512 * 1024;
	pub const BATCH_JOB_TTL_SECONDS: u64 = 3600;
	pub const MAX_BATCH_JOBS_PER_IP_PER_HOUR: i64 = 5;

	/// Body caps per route group (Bun's was 11 MB for every route). Sized for
	/// the TypeBox `maxLength`s with JSON escaping: domain/address tools take
	/// a few hundred characters, spam-check up to 51,000.
	pub const SMALL_BODY_BYTES: usize = 16 * 1024;
	pub const SPAM_BODY_BYTES: usize = 512 * 1024;
	pub const BATCH_BODY_BYTES: usize = 1024 * 1024;

	/// Approximate outbound DNS queries one request triggers, charged to the
	/// global budget on a cache miss (`DNS_COST` in `lib/fanout.ts`).
	pub mod dns_cost {
		pub const LOOKALIKE: i64 = 260;
		pub const BLOCKLIST: i64 = 450;
		pub const DOMAIN_REPUTATION: i64 = 80;
		pub const AUTH_CHECKER: i64 = 25;
		pub const WHO_SENDS: i64 = 35;
		pub const DOMAIN_AGE: i64 = 30;
		pub const BATCH_PER_ADDRESS: i64 = 3;
	}
}
