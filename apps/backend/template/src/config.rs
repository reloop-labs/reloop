//! Environment configuration. Names and defaults are the ones the TypeScript
//! service used (`template.config.ts`), so existing `.env` files keep working.
//! Rendering (`CHROMIUM_PATH`, `S3_*`) is read by `render`, collaboration
//! by `collab`.

use reloop_service::{
	config::{env_opt, env_or, env_parse},
	ws::WsConfig,
};

pub struct Config {
	pub port: u16,
	pub pg_url: String,
	pub redis_url: String,
	/// Public base URL; the auth service lives under it.
	pub base_url: String,
	pub node_env: String,
	pub nats_url: String,
	/// Sent to mail on test sends; also accepted from callers.
	pub internal_secret: String,
	/// `MAIL_INTERNAL_BASE_URL`, else `BASE_URL`; no trailing slash.
	pub mail_base_url: String,
	/// Test sends per organization per window (`TEMPLATE_TEST_SEND_ORG_MAX`).
	pub test_send_org_max: i64,
	/// `TEMPLATE_TEST_SEND_WINDOW_SECONDS`.
	pub test_send_window_seconds: i64,
	/// Origins, caps and timers of the `/collab` WebSocket.
	pub ws: WsConfig,
}

pub const DEFAULT_INTERNAL_SECRET: &str = "reloop_internal_secret_default_123";

/// `GET /v1/list` page size when `limit` is absent.
pub const DEFAULT_PAGE_SIZE: i64 = 10;
/// Largest `limit` on `GET /v1/list`.
pub const MAX_PAGE_SIZE: i64 = 100;
/// Offset pagination stops at `page × limit` past this (RUST.md checklist).
pub const MAX_OFFSET: i64 = 10_000;

impl Config {
	pub fn from_env() -> Self {
		let base_url = env_or("BASE_URL", "https://local.reloop.sh");
		Self {
			port: env_parse("PORT", 8019),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			node_env: env_or("NODE_ENV", "development"),
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
			internal_secret: env_or("RELOOP_INTERNAL_SECRET", DEFAULT_INTERNAL_SECRET),
			mail_base_url: env_opt("MAIL_INTERNAL_BASE_URL")
				.unwrap_or_else(|| base_url.clone())
				.trim_end_matches('/')
				.to_string(),
			test_send_org_max: env_int("TEMPLATE_TEST_SEND_ORG_MAX", 30),
			test_send_window_seconds: env_int("TEMPLATE_TEST_SEND_WINDOW_SECONDS", 3600),
			ws: WsConfig::from_env(&base_url),
			base_url,
		}
	}

	/// The audit log's `environment` field.
	pub fn environment(&self) -> &'static str {
		if self.node_env == "production" {
			"production"
		} else {
			"development"
		}
	}

	/// `{MAIL_INTERNAL_BASE_URL || BASE_URL}/api/mail/v1/send`.
	pub fn mail_send_url(&self) -> String {
		format!("{}/api/mail/v1/send", self.mail_base_url)
	}
}

/// `envInt`: a positive number (floored), else `fallback`.
pub fn env_int(name: &str, fallback: i64) -> i64 {
	parse_positive(env_opt(name).as_deref()).unwrap_or(fallback)
}

fn parse_positive(raw: Option<&str>) -> Option<i64> {
	let n: f64 = raw?.trim().parse().ok()?;
	(1.0..1e15).contains(&n).then(|| n.floor() as i64)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn env_ints_are_positive_or_the_fallback() {
		assert_eq!(parse_positive(Some("30")), Some(30));
		assert_eq!(parse_positive(Some(" 7.9 ")), Some(7));
		for bad in [
			None,
			Some(""),
			Some("0"),
			Some("-5"),
			Some("abc"),
			Some("inf"),
		] {
			assert_eq!(parse_positive(bad), None, "{bad:?}");
		}
	}
}
