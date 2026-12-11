//! Environment configuration. Names and defaults are the ones the TypeScript
//! service used (`webhook.config.ts`), so existing `.env` files keep working.

use reloop_service::config::{env_or, env_parse};

pub struct Config {
	pub port: u16,
	pub pg_url: String,
	pub redis_url: String,
	pub base_url: String,
	/// Unset means production, as in `webhook.config.ts`: development relaxes
	/// SSRF checks (http and private targets), so it is opt-in.
	pub node_env: String,
	pub nats_url: String,
}

impl Config {
	pub fn from_env() -> Self {
		Self {
			port: env_parse("PORT", 8013),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			base_url: env_or("BASE_URL", "https://local.reloop.sh"),
			node_env: env_or("NODE_ENV", "production"),
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
		}
	}

	pub fn is_production(&self) -> bool {
		!matches!(self.node_env.as_str(), "development" | "test")
	}

	/// The audit log's `environment` field (TS: `NODE_ENV === "production"`).
	pub fn environment(&self) -> &'static str {
		if self.node_env == "production" {
			"production"
		} else {
			"development"
		}
	}
}

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/webhook";

/// Session cache TTL in seconds (`createAuthPlugin({ ttl: 5 })`).
pub const SESSION_TTL: u64 = 5;

/// What get/list/update return in place of the signing secret
/// (`MASKED_WEBHOOK_SECRET`).
pub const MASKED_WEBHOOK_SECRET: &str = "whsec_••••••••";

/// Days in the list endpoint's health series.
pub const HEALTH_DAYS: usize = 7;

/// `page × limit` cap for offset pagination; past it, use `cursor`.
pub const MAX_OFFSET_WINDOW: u64 = 10_000;

/// Write-time limits on free-form webhook settings. The TS service had none;
/// the delivery worker sends `customHeaders` on every request and reads
/// `filteringOptions` per event, so both stay small.
pub const MAX_CUSTOM_HEADERS: usize = 20;
pub const MAX_CUSTOM_HEADER_NAME_LEN: usize = 256;
pub const MAX_CUSTOM_HEADER_VALUE_LEN: usize = 4096;
pub const MAX_FILTERING_OPTIONS_BYTES: usize = 16 * 1024;
/// Webhook URL length cap.
pub const MAX_URL_LEN: usize = 2048;
/// Trigger payload cap (serialized JSON).
pub const MAX_TRIGGER_PAYLOAD_BYTES: usize = 256 * 1024;
/// Subscriptions per webhook (the catalog is far smaller; duplicates are
/// collapsed).
pub const MAX_EVENTS: usize = 100;
/// Minimum length of a caller-chosen secret (`updateWebhookBody.secret`).
pub const MIN_SECRET_LEN: usize = 8;
pub const MAX_SECRET_LEN: usize = 255;
