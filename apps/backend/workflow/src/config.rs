//! Environment configuration. Names and defaults are the ones the TypeScript
//! service used (`workflow.config.ts`), so existing `.env` files keep working.
//! `WORKBENCH_USER` / `WORKBENCH_PASS` are gone with the BullMQ UI.

use reloop_service::config::{env_or, env_parse};

pub struct Config {
	pub port: u16,
	pub pg_url: String,
	pub redis_url: String,
	/// Public base URL: the auth service and the mail service's
	/// `/api/mail/v1/send` live under it.
	pub base_url: String,
	/// Unset means production, as in `workflow.config.ts`.
	pub node_env: String,
	pub nats_url: String,
	/// Sent to mail on every automation send; also accepted from callers.
	pub internal_secret: String,
}

pub const DEFAULT_INTERNAL_SECRET: &str = "reloop_internal_secret_default_123";

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/workflow";

/// Session cache TTL in seconds (`createAuthPlugin({ ttl: 5 })`).
pub const SESSION_TTL: u64 = 5;

/// List endpoints: `limit` default and maximum (TS `listQuery`).
pub const DEFAULT_PAGE_SIZE: i64 = 50;
pub const MAX_PAGE_SIZE: i64 = 100;
/// Offset pagination stops at `page × limit` past this (RUST.md checklist;
/// the TS lists were uncapped). Enrollments can page further with `cursor`.
pub const MAX_OFFSET: i64 = 10_000;

/// `GET /metrics?days=`: default and maximum.
pub const DEFAULT_METRICS_DAYS: i64 = 30;
pub const MAX_METRICS_DAYS: i64 = 90;

impl Config {
	pub fn from_env() -> Self {
		Self {
			port: env_parse("PORT", 8017),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			base_url: env_or("BASE_URL", "https://local.reloop.sh"),
			node_env: env_or("NODE_ENV", "production"),
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
			internal_secret: env_or("RELOOP_INTERNAL_SECRET", DEFAULT_INTERNAL_SECRET),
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

	/// `{BASE_URL}/api/mail/v1/send`.
	pub fn mail_send_url(&self) -> String {
		format!("{}/api/mail/v1/send", self.base_url.trim_end_matches('/'))
	}
}
