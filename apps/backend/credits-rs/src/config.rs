//! Environment configuration. Names and defaults are the TS service's
//! (`credits.config.ts`), so existing `.env` files keep working. OTLP export
//! is read by `reloop_service::telemetry`; `NODE_ENV` and
//! `NODE_TLS_REJECT_UNAUTHORIZED` by `reloop_service::http` (TLS checks are
//! skipped only with an explicit `NODE_ENV=development`). `INITIAL_CREDITS`
//! is not read: the TS declared it but never used it (new organizations get
//! their plan's monthly emails).
//!
//! No `Debug`: the struct holds the Polar token and webhook secret.

use reloop_service::config::{env_opt, env_or, env_parse};

/// Which Polar API the token belongs to (`POLAR_SERVER`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolarServer {
	Production,
	Sandbox,
}

impl PolarServer {
	/// `POLAR_API[server]`.
	pub fn api_base(self) -> &'static str {
		match self {
			Self::Production => "https://api.polar.sh",
			Self::Sandbox => "https://sandbox-api.polar.sh",
		}
	}

	pub fn as_str(self) -> &'static str {
		match self {
			Self::Production => "production",
			Self::Sandbox => "sandbox",
		}
	}
}

pub struct Config {
	pub port: u16,
	pub nats_url: String,
	pub base_url: String,
	pub redis_url: String,
	pub pg_url: String,
	pub internal_secret: String,
	/// `BILLING_ENABLED=true|1`.
	pub billing_enabled: bool,
	pub polar_access_token: String,
	/// Trimmed.
	pub polar_webhook_secret: String,
	/// One-time Polar product for credit packs (trimmed); empty means "find
	/// it by metadata".
	pub polar_credits_product_id: String,
	pub polar_server: PolarServer,
	pub billing_success_url: String,
	pub billing_return_url: String,
}

pub const DEFAULT_INTERNAL_SECRET: &str = "reloop_internal_secret_default_123";

/// `envFlag`.
fn env_flag(value: Option<&str>) -> bool {
	matches!(value, Some("true" | "1"))
}

impl Config {
	pub fn from_env() -> Self {
		Self {
			port: env_parse("PORT", 8023),
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
			base_url: env_or("BASE_URL", "https://local.reloop.sh"),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			internal_secret: env_or("RELOOP_INTERNAL_SECRET", DEFAULT_INTERNAL_SECRET),
			billing_enabled: env_flag(std::env::var("BILLING_ENABLED").ok().as_deref()),
			polar_access_token: std::env::var("POLAR_ACCESS_TOKEN").unwrap_or_default(),
			polar_webhook_secret: std::env::var("POLAR_WEBHOOK_SECRET")
				.unwrap_or_default()
				.trim()
				.to_string(),
			polar_credits_product_id: std::env::var("POLAR_CREDITS_PRODUCT_ID")
				.unwrap_or_default()
				.trim()
				.to_string(),
			polar_server: if env_opt("POLAR_SERVER").as_deref() == Some("production") {
				PolarServer::Production
			} else {
				PolarServer::Sandbox
			},
			billing_success_url: env_or(
				"BILLING_SUCCESS_URL",
				"https://local.reloop.sh/dashboard/settings/billing?checkout=success",
			),
			billing_return_url: env_or(
				"BILLING_RETURN_URL",
				"https://local.reloop.sh/dashboard/settings/billing",
			),
		}
	}

	/// `livePolarBilling.enabled`: billing on and a token set.
	pub fn polar_enabled(&self) -> bool {
		self.billing_enabled && !self.polar_access_token.is_empty()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn env_flag_accepts_true_and_one() {
		assert!(env_flag(Some("true")));
		assert!(env_flag(Some("1")));
		assert!(!env_flag(Some("TRUE")));
		assert!(!env_flag(Some("yes")));
		assert!(!env_flag(None));
	}

	#[test]
	fn polar_api_bases() {
		assert_eq!(PolarServer::Production.api_base(), "https://api.polar.sh");
		assert_eq!(
			PolarServer::Sandbox.api_base(),
			"https://sandbox-api.polar.sh"
		);
	}
}
