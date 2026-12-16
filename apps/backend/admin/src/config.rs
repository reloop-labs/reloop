//! Environment configuration. Names and defaults are the ones the TypeScript
//! service used (`admin.config.ts`), so existing `.env` files keep working.
//!
//! `NODE_TLS_REJECT_UNAUTHORIZED` is not read: `reloop_service::http` only
//! skips TLS checks when `NODE_ENV=development` is set explicitly.

use reloop_service::config::{env_opt, env_or, env_parse};

pub struct Config {
	pub port: u16,
	pub pg_url: String,
	pub redis_url: String,
	pub nats_url: String,
	pub node_env: String,
	/// Public base URL; the auth service lives under it. Also an allowed
	/// browser origin.
	pub base_url: String,
	/// `RELOOP_INTERNAL_SECRET`: accepted from other services (rate-limit
	/// bypass) by the shared middleware.
	pub internal_secret: String,
	/// Sign-in and domain-added alerts; the fallback for the two below.
	pub slack_webhook_url: String,
	/// Support-message alerts (`SLACK_SUPPORT_WEBHOOK_URL`, else
	/// `SLACK_WEBHOOK_URL`; the fallback is applied in `slack.rs`).
	pub slack_support_webhook_url: String,
	/// Abuse and email-failure alerts (`SLACK_ALERTS_WEBHOOK_URL`, else
	/// `SLACK_WEBHOOK_URL`).
	pub slack_alerts_webhook_url: String,
	/// The operator console's base URL: an allowed browser origin and the
	/// base of links in Slack alerts. `CONSOLE_BASE_URL`, else `BASE_URL`,
	/// else `https://reloop.sh`.
	pub console_base_url: String,
	/// Extra browser origins (comma-separated) allowed to call the admin API
	/// with credentials, on top of `BASE_URL` and `CONSOLE_BASE_URL`.
	pub admin_allowed_origins: String,
	/// The user the signup welcome support message is sent as (trimmed;
	/// empty means the first platform admin).
	pub support_welcome_sender_email: String,
	/// `ABUSE_AUTO_RESTRICT`: restrict an organization automatically on
	/// strong phishing evidence or repeated blocked sends. On unless set to
	/// `false`.
	pub abuse_auto_restrict: bool,
	/// `ABUSE_RESTRICT_BLOCKED_THRESHOLD` (3): blocked phishing / scam sends
	/// within an hour that restrict the organization.
	pub abuse_restrict_blocked_threshold: i64,
}

pub const DEFAULT_INTERNAL_SECRET: &str = "reloop_internal_secret_default_123";

/// Session cache TTL in seconds (the TS auth plugin's `ttl: 5`).
pub const SESSION_TTL: u64 = 5;

/// Path prefix of the cookie-authenticated admin and support API (relative
/// to the service; the full path is `/api/admin/v1/`). State-changing
/// requests under it need a trusted origin (`origin_guard.rs`).
pub const PROTECTED_PATH_PREFIX: &str = "/api/admin/v1/";

impl Config {
	pub fn from_env() -> Self {
		let base_url = env_or("BASE_URL", "https://local.reloop.sh");
		let console_base_url = env_opt("CONSOLE_BASE_URL")
			.or_else(|| env_opt("BASE_URL"))
			.unwrap_or_else(|| "https://reloop.sh".to_string());
		Self {
			port: env_parse("PORT", 8024),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
			node_env: env_or("NODE_ENV", "development"),
			base_url,
			internal_secret: env_or("RELOOP_INTERNAL_SECRET", DEFAULT_INTERNAL_SECRET),
			slack_webhook_url: env_or("SLACK_WEBHOOK_URL", ""),
			slack_support_webhook_url: env_or("SLACK_SUPPORT_WEBHOOK_URL", ""),
			slack_alerts_webhook_url: env_or("SLACK_ALERTS_WEBHOOK_URL", ""),
			console_base_url,
			admin_allowed_origins: env_or("ADMIN_ALLOWED_ORIGINS", ""),
			support_welcome_sender_email: env_or("SUPPORT_WELCOME_SENDER_EMAIL", "")
				.trim()
				.to_string(),
			abuse_auto_restrict: env_or("ABUSE_AUTO_RESTRICT", "true").trim() != "false",
			abuse_restrict_blocked_threshold: env_parse::<i64>(
				"ABUSE_RESTRICT_BLOCKED_THRESHOLD",
				3,
			)
			.max(1),
		}
	}
}
