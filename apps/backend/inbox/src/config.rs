//! Environment configuration. Names and defaults are the ones the TypeScript
//! service used (`inbox.config.ts`), so existing `.env` files keep working.
//!
//! `NODE_TLS_REJECT_UNAUTHORIZED` is read for parity but not applied: the TS
//! service turned off TLS checks for every outbound call outside production;
//! here outbound HTTP follows `reloop_service::http` (checks skipped only with
//! an explicit `NODE_ENV=development`), and the IMAP save follows
//! `MAILSTORE_IMAP_SERVERNAME` / `NODE_ENV` as in TS.

use std::time::Duration;

use reloop_service::config::{env_opt, env_or, env_parse};

pub struct Config {
	/// `PORT` (8028).
	pub port: u16,
	pub pg_url: String,
	pub redis_url: String,
	/// Public base URL. The mail service (`/api/mail/v1/send`), the webhook
	/// service (`/api/webhook`) and the tools service
	/// (`/api/tools/v1/deliverability-test/inject`) are called under it.
	pub base_url: String,
	/// Defaults to `development`, as in `inbox.config.ts`.
	pub node_env: String,
	/// Read for parity with `inbox.config.ts`; see the module docs.
	pub node_tls_reject_unauthorized: String,
	pub nats_url: String,
	/// Accepted from callers (`x-internal-secret`) and sent to the mail
	/// service on scheduled sends and by Dovecot's event hook.
	pub internal_secret: String,
	/// The secret `/internal/mail-events` accepts: `internal_secret` through
	/// `reloop_service::config::sanitize_internal_secret`, so the published
	/// default (or an empty value) is refused outside explicit development,
	/// as the shared Authenticator does. `None`: the endpoint answers 401.
	pub accepted_internal_secret: Option<String>,
	/// AI compose. Empty: the heuristic fallbacks answer.
	pub openrouter_api_key: String,
	pub openrouter_model: String,
	/// Dovecot's doveadm HTTP API, on the internal network only.
	pub doveadm_url: String,
	/// Empty in production unless set; a placeholder key elsewhere.
	pub doveadm_api_key: String,
	/// The certificate name of Dovecot's internal IMAP listener (saves).
	pub mailstore_imap_servername: String,
}

pub const DEFAULT_INTERNAL_SECRET: &str = "reloop_internal_secret_default_123";

/// The local Dovecot's key (`inbox.config.ts`), used unless `NODE_ENV` is
/// `production`.
pub const LOCAL_DOVEADM_API_KEY: &str = "reloop_local_doveadm_api_key_000000001";

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/inbox";

/// Session cache TTL in seconds (`createAuthPlugin({ ttl: 5 })`).
pub const SESSION_TTL: u64 = 5;

/// `User-Agent` on calls to the mail, webhook and tools services
/// (`requireUserAgentPlugin` refuses requests without one).
pub const SERVICE_USER_AGENT: &str = "ReloopInbox/1.0";

/// `idempotencyPlugin({ excludePathSuffixes })`: webhook create returns its
/// signing secret; never cache it.
pub const IDEMPOTENCY_EXCLUDED_SUFFIXES: &[&str] = &["/inbox/v1/webhooks"];

/// The pending-outbound flush (`Patterns.everySenconds(15)`).
pub const PENDING_OUTBOUND_CRON: &str = "*/15 * * * * *";

/// The JetStream stream `loader.ts` ensures at boot.
pub const KUMOMTA_INBOUND_STREAM: &str = "kumomta-inbound";
pub const KUMOMTA_INBOUND_SUBJECTS: &[&str] = &["kumomta.inbound_received"];

/// doveadm HTTP calls (`createDoveadmClient` default).
pub const DOVEADM_TIMEOUT: Duration = Duration::from_secs(15);

impl Config {
	pub fn from_env() -> Self {
		// `process.env.NODE_ENV === "production"`, before the config default.
		let raw_production = env_opt("NODE_ENV").as_deref() == Some("production");
		let internal_secret = env_or("RELOOP_INTERNAL_SECRET", DEFAULT_INTERNAL_SECRET);
		Self {
			port: env_parse("PORT", 8028),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			base_url: env_or("BASE_URL", "https://local.reloop.sh"),
			node_env: env_or("NODE_ENV", "development"),
			node_tls_reject_unauthorized: env_or("NODE_TLS_REJECT_UNAUTHORIZED", "0"),
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
			accepted_internal_secret: reloop_service::config::sanitize_internal_secret(Some(
				internal_secret.clone(),
			)),
			internal_secret,
			openrouter_api_key: env_or("OPENROUTER_API_KEY", ""),
			openrouter_model: env_or("OPENROUTER_MODEL", "openai/gpt-4o-mini"),
			doveadm_url: env_or("DOVEADM_URL", "http://127.0.0.1:2480"),
			doveadm_api_key: env_opt("DOVEADM_API_KEY").unwrap_or_else(|| {
				if raw_production {
					String::new()
				} else {
					LOCAL_DOVEADM_API_KEY.to_string()
				}
			}),
			mailstore_imap_servername: env_or("MAILSTORE_IMAP_SERVERNAME", "imap.reloop.sh"),
		}
	}

	/// `inboxConfig.NODE_ENV === "production"` (unset counts as development).
	pub fn is_production(&self) -> bool {
		self.node_env == "production"
	}

	/// The audit log's `environment` field (`process.env.NODE_ENV ===
	/// "production"`).
	pub fn environment(&self) -> &'static str {
		if self.is_production() {
			"production"
		} else {
			"development"
		}
	}

	/// `${BASE_URL}/api/mail/v1/send` (no trailing-slash trim, as in TS).
	pub fn mail_send_url(&self) -> String {
		format!("{}/api/mail/v1/send", self.base_url)
	}

	/// `${BASE_URL}/api/webhook${path}` (no trailing-slash trim, as in TS).
	pub fn webhook_service_url(&self, path: &str) -> String {
		format!("{}/api/webhook{path}", self.base_url)
	}

	/// `${BASE_URL without one trailing slash}/api/tools/v1/deliverability-test/inject`.
	pub fn deliverability_inject_url(&self) -> String {
		let base = self.base_url.strip_suffix('/').unwrap_or(&self.base_url);
		format!("{base}/api/tools/v1/deliverability-test/inject")
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn urls_match_the_typescript_service() {
		let mut config = Config::from_env();
		config.base_url = "https://reloop.sh/".into();
		assert_eq!(
			config.deliverability_inject_url(),
			"https://reloop.sh/api/tools/v1/deliverability-test/inject"
		);
		config.base_url = "https://reloop.sh".into();
		assert_eq!(config.mail_send_url(), "https://reloop.sh/api/mail/v1/send");
		assert_eq!(
			config.webhook_service_url("/v1/webhooks/wh_1"),
			"https://reloop.sh/api/webhook/v1/webhooks/wh_1"
		);
	}
}
