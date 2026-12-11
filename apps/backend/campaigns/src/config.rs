//! Environment configuration. Names and defaults are the ones the TypeScript
//! service used (`campaigns.config.ts`), so existing `.env` files keep working.

use reloop_service::config::{env_opt, env_or, env_parse};

pub struct Config {
	pub port: u16,
	pub pg_url: String,
	pub redis_url: String,
	/// Public base URL: the auth service and the mail service's
	/// `/api/mail/v1/send` live under it.
	pub base_url: String,
	/// Public origin for unsubscribe URLs when the sender domain has no
	/// custom tracking domain. No trailing slash.
	pub tracking_base_url: String,
	pub node_env: String,
	pub nats_url: String,
	/// Sent to mail on every campaign send; also accepted from callers.
	pub internal_secret: String,
	/// Signs preferences tokens; must equal the contacts service's value.
	pub preferences_secret: String,
}

pub const DEFAULT_INTERNAL_SECRET: &str = "reloop_internal_secret_default_123";

/// `GET /v1/list` page size when `limit` is absent.
pub const DEFAULT_PAGE_SIZE: i64 = 10;
/// Largest `limit` on `GET /v1/list`.
pub const MAX_PAGE_SIZE: i64 = 100;
/// `GET /v1/{id}/recipients` defaults.
pub const RECIPIENTS_DEFAULT_PAGE_SIZE: i64 = 50;
pub const RECIPIENTS_MAX_PAGE_SIZE: i64 = 100;
/// Offset pagination stops at `page × limit` past this (RUST.md checklist).
pub const MAX_OFFSET: i64 = 10_000;

impl Config {
	pub fn from_env() -> Self {
		let node_env = env_or("NODE_ENV", "development");
		let base_url = env_or("BASE_URL", "https://local.reloop.sh");
		Self {
			port: env_parse("PORT", 8027),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			tracking_base_url: tracking_base_url(
				env_opt("TRACKING_BASE_URL"),
				env_opt("TRACKING_DOMAIN"),
				&node_env,
				env_opt("HOST_DOMAIN"),
				&base_url,
			),
			base_url,
			node_env,
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
			internal_secret: env_or("RELOOP_INTERNAL_SECRET", DEFAULT_INTERNAL_SECRET),
			preferences_secret: env_or(
				"PREFERENCES_SECRET",
				"reloop-preferences-secret-key-change-in-prod",
			),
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

	/// `{BASE_URL}/api/mail/v1/send`.
	pub fn mail_send_url(&self) -> String {
		format!("{}/api/mail/v1/send", self.base_url.trim_end_matches('/'))
	}
}

/// `TRACKING_BASE_URL` → `TRACKING_DOMAIN` → `https://link.<HOST_DOMAIN>` in
/// production, else `BASE_URL`; trailing slashes removed.
fn tracking_base_url(
	tracking_base_url: Option<String>,
	tracking_domain: Option<String>,
	node_env: &str,
	host_domain: Option<String>,
	base_url: &str,
) -> String {
	let value = tracking_base_url.or(tracking_domain).unwrap_or_else(|| {
		if node_env == "production" {
			let host = host_domain.unwrap_or_else(|| "reloop.sh".into());
			let host = host
				.strip_prefix("https://")
				.or_else(|| host.strip_prefix("http://"))
				.unwrap_or(&host)
				.to_string();
			format!("https://link.{host}")
		} else {
			base_url.to_string()
		}
	});
	value.trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn tracking_base_url_falls_back_like_the_ts_config() {
		let base = "https://local.reloop.sh";
		assert_eq!(
			tracking_base_url(Some("https://t.x/".into()), None, "production", None, base),
			"https://t.x"
		);
		assert_eq!(
			tracking_base_url(None, Some("https://d.x".into()), "production", None, base),
			"https://d.x"
		);
		assert_eq!(
			tracking_base_url(None, None, "production", None, base),
			"https://link.reloop.sh"
		);
		assert_eq!(
			tracking_base_url(
				None,
				None,
				"production",
				Some("https://acme.io".into()),
				base
			),
			"https://link.acme.io"
		);
		assert_eq!(
			tracking_base_url(None, None, "development", None, base),
			base
		);
	}
}
