//! Environment configuration: `mail.config.ts` (`mailConfig`), same names
//! and defaults, so existing `.env` files keep working. OTLP export is read
//! by `reloop_service::telemetry`; `NODE_ENV` and TLS checks for internal
//! calls by `reloop_service::http` (the TS set
//! `NODE_TLS_REJECT_UNAUTHORIZED=0` outside production; Rust skips TLS
//! checks only with an explicit `NODE_ENV=development`, like every port).
//!
//! Env vars the TS read outside `mailConfig`, at the place it read them
//! (keep it that way, some are read per call so tests can set them):
//!
//! | Variable | Read by (TS) | Rust owner |
//! | --- | --- | --- |
//! | `BLOCKED_DOMAINS` | `lib/outbound-guard.ts`, `steps/step-5b-inject-tracking.ts` (module load) | `reloop_send::content_guard`, `tracking::inject` |
//! | `BRAND_BLOCKLIST` | `lib/outbound-guard.ts` (module load) | `reloop_send::content_guard` |
//! | `ALLOW_NON_LATIN_SUBJECTS`, `ALLOW_CROSS_DOMAIN_REPLY_TO` | `lib/outbound-guard.ts` (module load) | `guards::outbound` |
//! | `ALLOW_NON_LATIN_SUBJECT_ORGS` | `lib/outbound-guard.ts` (per call) | `guards::outbound` |
//! | `GEOIP_DB_PATH` | `lib/engagement-context.ts` (first lookup) | `tracking::engagement` |
//! | `SELF_HOSTED` | `@reloop/db/self-hosted` (per call) | `reloop_service::billing::is_self_hosted` |
//! | `UNDELIVERABLE_RECIPIENT_DOMAINS` | `@reloop/db/undeliverable-recipient-domains` (per call) | `reloop_send::undeliverable` |
//! | `KUMOMTA_RSPAMD_URL`, ... | `@reloop/db/spam-check` | `reloop_send::spam_check` |
//! | `DNSBL_RESOLVERS`, `SPAMHAUS_DQS_KEY`, `GOOGLE_SAFE_BROWSING_KEY`, `LINK_REPUTATION_DISABLED` | Rust only (first linked message) | `reloop_send::link_reputation` |
//! | `PAST_DUE_GRACE_DAYS`, ... | `@reloop/db/reserve-send-credits` | `reloop_send::reserve_send_credits` |
//! | `DNS_RESOLVERS`, ... | `@reloop/dns` | `reloop_dns` |
//! | `TRACKING_BASE_URL`, `TRACKING_DOMAIN`, `HOST_DOMAIN` | `mailConfig.TRACKING_BASE_URL` | [`Config::tracking_base_url`] |
//!
//! No `Debug`: the struct holds secrets.

use reloop_service::config::{env_or, env_parse};

pub const DEFAULT_INTERNAL_SECRET: &str = "reloop_internal_secret_default_123";
pub const DEFAULT_TRACKING_SECRET: &str = "reloop_tracking_secret_default_123";
/// Shared with the contacts service (`PREFERENCES_SECRET`).
pub const DEFAULT_PREFERENCES_SECRET: &str = "reloop-preferences-secret-key-change-in-prod";
/// Local Dovecot's doveadm key; production has no default.
pub const DEFAULT_LOCAL_DOVEADM_API_KEY: &str = "reloop_local_doveadm_api_key_000000001";

pub struct Config {
	/// `PORT` (8015).
	pub port: u16,
	pub pg_url: String,
	pub redis_url: String,
	/// `BASE_URL`: the auth service and the upload service
	/// (`${BASE_URL}/api/upload`) live under it; its scheme picks the
	/// tracking/unsubscribe protocol.
	pub base_url: String,
	/// `TRACKING_BASE_URL`: public origin for click redirects and open
	/// pixels without a custom tracking domain (the links app host, e.g.
	/// `link.reloop.sh`). Trailing slashes removed.
	pub tracking_base_url: String,
	pub kumomta_http_url: String,
	/// Dovecot's doveadm API (internal network only), for filing sent
	/// messages in the sender mailbox's Sent folder.
	pub doveadm_url: String,
	/// Empty in production unless set: then nothing is filed.
	pub doveadm_api_key: String,
	/// Saves go over IMAP on Dovecot's internal listener; its certificate is
	/// the public IMAP host's.
	pub mailstore_imap_servername: String,
	/// `NODE_ENV` (default `development`).
	pub node_env: String,
	pub nats_url: String,
	pub tracking_secret: String,
	/// `RELOOP_INTERNAL_SECRET`: internal auth, and the KumoMTA inject key
	/// for session/internal sends.
	pub internal_secret: String,
	/// Signs the per-recipient token in `{{{unsubscribe_url}}}`; must match
	/// the contacts service.
	pub preferences_secret: String,

	// ── Rate limiting (middleware/rate-limiter.ts) ───────────────────
	/// Per IP.
	pub rate_limit_ip_max: i64,
	pub rate_limit_ip_window_seconds: i64,
	/// Per organization (per email).
	pub rate_limit_org_max: i64,
	pub rate_limit_org_window_seconds: i64,
	/// Per organization per day (request ceiling, not plan quota).
	pub rate_limit_org_daily_max: i64,
	/// Per user.
	pub rate_limit_user_max: i64,
	pub rate_limit_user_window_seconds: i64,
	/// Global (per email).
	pub rate_limit_global_max: i64,
	pub rate_limit_global_window_seconds: i64,
}

impl Config {
	pub fn from_env() -> Self {
		let node_env = env_or("NODE_ENV", "development");
		let production = node_env == "production";
		Self {
			port: env_parse("PORT", 8015),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			base_url: env_or("BASE_URL", "https://local.reloop.sh"),
			tracking_base_url: reloop_service::unsubscribe::tracking_base_url(),
			kumomta_http_url: env_or("KUMOMTA_HTTP_URL", "http://localhost:8020"),
			doveadm_url: env_or("DOVEADM_URL", "http://127.0.0.1:2480"),
			doveadm_api_key: env_or(
				"DOVEADM_API_KEY",
				if production {
					""
				} else {
					DEFAULT_LOCAL_DOVEADM_API_KEY
				},
			),
			mailstore_imap_servername: env_or("MAILSTORE_IMAP_SERVERNAME", "imap.reloop.sh"),
			node_env,
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
			tracking_secret: env_or("TRACKING_SECRET", DEFAULT_TRACKING_SECRET),
			internal_secret: env_or("RELOOP_INTERNAL_SECRET", DEFAULT_INTERNAL_SECRET),
			preferences_secret: env_or("PREFERENCES_SECRET", DEFAULT_PREFERENCES_SECRET),
			rate_limit_ip_max: env_parse("RATE_LIMIT_IP_MAX", 20),
			rate_limit_ip_window_seconds: env_parse("RATE_LIMIT_IP_WINDOW_SECONDS", 60),
			rate_limit_org_max: env_parse("RATE_LIMIT_ORG_MAX", 100),
			rate_limit_org_window_seconds: env_parse("RATE_LIMIT_ORG_WINDOW_SECONDS", 60),
			rate_limit_org_daily_max: env_parse("RATE_LIMIT_ORG_DAILY_MAX", 5000),
			rate_limit_user_max: env_parse("RATE_LIMIT_USER_MAX", 50),
			rate_limit_user_window_seconds: env_parse("RATE_LIMIT_USER_WINDOW_SECONDS", 60),
			rate_limit_global_max: env_parse("RATE_LIMIT_GLOBAL_MAX", 500),
			rate_limit_global_window_seconds: env_parse("RATE_LIMIT_GLOBAL_WINDOW_SECONDS", 60),
		}
	}

	pub fn is_production(&self) -> bool {
		self.node_env == "production"
	}

	/// Not in the TS: in production, `TRACKING_SECRET` unset (or set to the
	/// public default) means anyone can sign open/click tokens (an open
	/// redirect on the link domain and forged engagement events), so the
	/// service refuses to start. `PREFERENCES_SECRET` needs no check here:
	/// with the default in production, unsubscribe links already fall back
	/// to mailto (`canSignTokens`) and the mail service never verifies them.
	pub fn check_secrets(&self) -> anyhow::Result<()> {
		if self.is_production() && self.tracking_secret == DEFAULT_TRACKING_SECRET {
			tracing::error!(
				"TRACKING_SECRET is unset or the known insecure default; set a strong unique secret"
			);
			anyhow::bail!("TRACKING_SECRET must be set to a strong unique secret in production");
		}
		Ok(())
	}

	/// `mailConfig.BASE_URL.startsWith("https://") ? "https://" : "http://"`
	/// (custom tracking domains, unsubscribe base).
	pub fn tracking_protocol(&self) -> &'static str {
		reloop_service::unsubscribe::tracking_protocol(&self.base_url)
	}

	/// `NODE_ENV === "production" ? "production" : "development"` (audit
	/// entries).
	pub fn audit_environment(&self) -> &'static str {
		if self.is_production() {
			"production"
		} else {
			"development"
		}
	}
}

#[cfg(test)]
pub fn test_config() -> Config {
	Config {
		port: 8015,
		pg_url: "postgresql://reloop:reloop123@localhost:5432/reloop".into(),
		redis_url: "redis://:reloop123@localhost:6379".into(),
		base_url: "https://local.reloop.sh".into(),
		tracking_base_url: "https://local.reloop.sh".into(),
		kumomta_http_url: "http://localhost:8020".into(),
		doveadm_url: "http://127.0.0.1:2480".into(),
		doveadm_api_key: DEFAULT_LOCAL_DOVEADM_API_KEY.into(),
		mailstore_imap_servername: "imap.reloop.sh".into(),
		node_env: "development".into(),
		nats_url: "nats://localhost:4222".into(),
		tracking_secret: DEFAULT_TRACKING_SECRET.into(),
		internal_secret: DEFAULT_INTERNAL_SECRET.into(),
		preferences_secret: DEFAULT_PREFERENCES_SECRET.into(),
		rate_limit_ip_max: 20,
		rate_limit_ip_window_seconds: 60,
		rate_limit_org_max: 100,
		rate_limit_org_window_seconds: 60,
		rate_limit_org_daily_max: 5000,
		rate_limit_user_max: 50,
		rate_limit_user_window_seconds: 60,
		rate_limit_global_max: 500,
		rate_limit_global_window_seconds: 60,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn production_refuses_the_default_tracking_secret() {
		let mut config = test_config();
		assert!(
			config.check_secrets().is_ok(),
			"development keeps the default"
		);
		config.node_env = "production".into();
		assert!(config.check_secrets().is_err());
		config.tracking_secret = "a-strong-unique-secret".into();
		assert!(config.check_secrets().is_ok());
	}
}
