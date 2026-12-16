//! Environment, a port of `src/domain.config.ts`: same variable names and
//! defaults. Read once at startup into [`Config`].
//!
//! Read elsewhere (by the shared crates, also with the TS names):
//! `SELF_HOSTED` (`reloop_service::billing::is_self_hosted`),
//! `WEBHOOK_ENCRYPTION_KEY` (`reloop_webhook_delivery::secret`, SMTP relay
//! passwords), `DNS_RESOLVERS` / `DNSBL_RESOLVERS` / `SPAMHAUS_DQS_KEY`
//! (`reloop_dns::verify`, `reloop_dns::resolver`, DBL check),
//! `UNDELIVERABLE_RECIPIENT_DOMAINS`, `PAST_DUE_GRACE_DAYS`, `RSPAMD_URL`,
//! `KUMOMTA_RSPAMD_URL`, `RSPAMD_OUTBOUND_*` (send gates),
//! `SMTP_CONTENT_GUARD` (`shadow` default, `enforce`: the API's display-name
//! and URL blocklist on SMTP mail, read in `routes::mta::log_incoming`),
//! `GOOGLE_SAFE_BROWSING_KEY`, `LINK_REPUTATION_DISABLED`
//! (`reloop_send::link_reputation`, with `DNSBL_RESOLVERS` /
//! `SPAMHAUS_DQS_KEY` for the link DBL lookups),
//! `SSRF_ALLOW_PRIVATE`, `TRUSTED_PROXY_HOPS`, `TRUST_CLOUDFLARE_HEADERS`,
//! `API_RATE_LIMIT_*`, `OTEL_EXPORTER_OTLP_*`.

use reloop_service::config::{env_opt, env_or, sanitize_internal_secret};

/// `domainConfig.constants`.
pub mod constants {
	/// DKIM RSA modulus length (`keyLength`).
	pub const KEY_LENGTH: usize = 2048;
	/// `mxPriority`.
	pub const MX_PRIORITY: i32 = 10;
	/// Stored default; receiving MX uses the verified domain host, not this label.
	pub const DEFAULT_CUSTOM_RETURN_PATH: &str = "inbound";
	/// Customer tracking CNAME host label (e.g. link.example.com → link.reloop.sh).
	pub const DEFAULT_TRACKING_SUBDOMAIN: &str = "link";
}

/// `CHECK_RECIPIENT_MAX_MISSES` when unset or not a positive integer.
pub const DEFAULT_CHECK_RECIPIENT_MAX_MISSES: i64 = 300;

#[derive(Debug, Clone)]
pub struct Config {
	/// `PORT` (8011).
	pub port: u16,
	/// `PG_URL`.
	pub pg_url: String,
	/// `REDIS_URL`.
	pub redis_url: String,
	/// `BASE_URL` (`https://local.reloop.sh`).
	pub base_url: String,
	/// `NODE_ENV` (`development`).
	pub node_env: String,
	/// `HOST_DOMAIN` (`reloop.sh`).
	pub host_domain: String,
	/// `TRACKING_DOMAIN` (`link.<HOST_DOMAIN>`).
	pub tracking_domain: String,
	/// `DKIM_SELECTOR` (`reloop`).
	pub dkim_selector: String,
	/// `RELOOP_SENDER_DOMAIN`: system product mail From domain. Reserved when
	/// set. Empty when unset.
	pub reloop_sender_domain: String,
	/// `NATS_URL`.
	pub nats_url: String,
	/// `RELOOP_INTERNAL_SECRET` as configured (default
	/// `reloop_internal_secret_default_123`), given to the authenticator,
	/// which drops known insecure defaults in production itself.
	pub internal_secret: String,
	/// The internal secret routes compare against
	/// (`sanitizeInternalSecret(RELOOP_INTERNAL_SECRET, NODE_ENV)`): `None`
	/// when unset or a known insecure default in production, so every
	/// internal call is refused.
	pub configured_internal_secret: Option<String>,
	/// `CHECK_RECIPIENT_REQUIRE_SECRET` (`true`, any case): refuse
	/// `/check-recipient` callers without the internal secret.
	pub check_recipient_require_secret: bool,
	/// `CHECK_RECIPIENT_MAX_MISSES` (300): unknown-address lookups per IP per
	/// minute for anonymous `/check-recipient` callers.
	pub check_recipient_max_misses: i64,
	/// `DOMAIN_CONNECT_PROVIDER_ID` (`reloop.sh`).
	pub domain_connect_provider_id: String,
	/// `DOMAIN_CONNECT_SERVICE_ID` (`email-setup`).
	pub domain_connect_service_id: String,
	/// `DOMAIN_CONNECT_SIGNING_PRIVATE_KEY` with literal `\n` turned into
	/// newlines and trimmed (Coolify/Docker store multiline PEMs that way).
	/// Empty when unset.
	pub domain_connect_signing_private_key: String,
	/// `DOMAIN_CONNECT_SIGNING_PUB_KEY_ID` (`_dc`).
	pub domain_connect_signing_pub_key_id: String,
}

/// `positiveIntOr`: a typo in an env var must not silently disable a limit.
pub fn positive_int_or(raw: Option<&str>, fallback: i64) -> i64 {
	raw.and_then(|value| parse_js_integer(value.trim()))
		.filter(|n| *n > 0)
		.unwrap_or(fallback)
}

/// `Number(raw)` when it is an integer (`"300"`, `"3e2"`, `"300.0"`).
fn parse_js_integer(raw: &str) -> Option<i64> {
	if raw.is_empty() {
		return None;
	}
	let value: f64 = raw.parse().ok()?;
	(value.is_finite() && value.fract() == 0.0 && value.abs() < 9.007_199_254_740_992e15)
		.then_some(value as i64)
}

/// `(process.env.X || "").replace(/\\n/g, "\n").trim()`.
pub fn normalize_pem(raw: &str) -> String {
	raw.replace("\\n", "\n").trim().to_string()
}

impl Config {
	pub fn from_env() -> Self {
		let host_domain = env_or("HOST_DOMAIN", "reloop.sh");
		let node_env = env_or("NODE_ENV", "development");
		let internal_secret = env_or(
			"RELOOP_INTERNAL_SECRET",
			"reloop_internal_secret_default_123",
		);
		Self {
			port: env_or("PORT", "8011").parse().unwrap_or(8011),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			base_url: env_or("BASE_URL", "https://local.reloop.sh"),
			tracking_domain: env_or("TRACKING_DOMAIN", &format!("link.{host_domain}")),
			dkim_selector: env_or("DKIM_SELECTOR", "reloop"),
			reloop_sender_domain: env_or("RELOOP_SENDER_DOMAIN", ""),
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
			configured_internal_secret: sanitize_internal_secret(Some(internal_secret.clone())),
			internal_secret,
			check_recipient_require_secret: env_opt("CHECK_RECIPIENT_REQUIRE_SECRET")
				.is_some_and(|v| v.to_lowercase() == "true"),
			check_recipient_max_misses: positive_int_or(
				env_opt("CHECK_RECIPIENT_MAX_MISSES").as_deref(),
				DEFAULT_CHECK_RECIPIENT_MAX_MISSES,
			),
			domain_connect_provider_id: env_or("DOMAIN_CONNECT_PROVIDER_ID", "reloop.sh"),
			domain_connect_service_id: env_or("DOMAIN_CONNECT_SERVICE_ID", "email-setup"),
			domain_connect_signing_private_key: normalize_pem(&env_or(
				"DOMAIN_CONNECT_SIGNING_PRIVATE_KEY",
				"",
			)),
			domain_connect_signing_pub_key_id: env_or("DOMAIN_CONNECT_SIGNING_PUB_KEY_ID", "_dc"),
			host_domain,
			node_env,
		}
	}

	/// `NODE_ENV === "production"`.
	pub fn is_production(&self) -> bool {
		self.node_env == "production"
	}

	/// The audit log's `environment`.
	pub fn environment(&self) -> &'static str {
		if self.is_production() {
			"production"
		} else {
			"development"
		}
	}

	/// Defaults for tests: what `from_env` returns with no variables set.
	#[cfg(test)]
	pub fn for_tests() -> Self {
		Self {
			port: 8011,
			pg_url: "postgresql://reloop:reloop123@localhost:5432/reloop".into(),
			redis_url: "redis://:reloop123@localhost:6379".into(),
			base_url: "https://local.reloop.sh".into(),
			node_env: "development".into(),
			host_domain: "reloop.sh".into(),
			tracking_domain: "link.reloop.sh".into(),
			dkim_selector: "reloop".into(),
			reloop_sender_domain: String::new(),
			nats_url: "nats://localhost:4222".into(),
			internal_secret: "test-internal-secret".into(),
			configured_internal_secret: Some("test-internal-secret".into()),
			check_recipient_require_secret: false,
			check_recipient_max_misses: DEFAULT_CHECK_RECIPIENT_MAX_MISSES,
			domain_connect_provider_id: "reloop.sh".into(),
			domain_connect_service_id: "email-setup".into(),
			domain_connect_signing_private_key: String::new(),
			domain_connect_signing_pub_key_id: "_dc".into(),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn positive_int_or_like_typescript() {
		assert_eq!(positive_int_or(None, 300), 300);
		assert_eq!(positive_int_or(Some(""), 300), 300);
		assert_eq!(positive_int_or(Some("abc"), 300), 300);
		assert_eq!(positive_int_or(Some("0"), 300), 300);
		assert_eq!(positive_int_or(Some("-5"), 300), 300);
		assert_eq!(positive_int_or(Some("1.5"), 300), 300);
		assert_eq!(positive_int_or(Some("50"), 300), 50);
		assert_eq!(positive_int_or(Some("5e1"), 300), 50);
	}

	#[test]
	fn pem_newlines() {
		assert_eq!(normalize_pem("  a\\nb\\n  "), "a\nb");
		assert_eq!(normalize_pem(""), "");
	}
}
