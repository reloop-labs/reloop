//! Environment configuration. Names and defaults are the ones the TypeScript
//! service used (`logs.config.ts`), so existing `.env` files keep working.

use std::time::Duration;

use reloop_service::config::{env_opt, env_or, env_parse};

pub struct Config {
	pub port: u16,
	pub node_env: String,
	pub redis_url: String,
	pub base_url: String,
	pub nats_url: String,
	pub pg_url: String,
	/// Sent-email retention: "dry-run" (default), "enforce" or "off". Read by
	/// the ingestion crons.
	pub email_retention_mode: String,
	/// Domain the platform sends the onboarding test email from
	/// (`ONBOARDING_TEST_DOMAIN`, as in the email service). Without it the
	/// onboarding handoff claims nothing.
	pub onboarding_test_domain: Option<String>,
	/// `@reloop/brand`'s `appName`, from `APP_NAME`.
	pub app_name: String,
	/// Limits and checks of `GET /v1/ws`.
	pub ws: WsConfig,
}

/// Sockets one organization may hold open on an instance.
pub const WS_MAX_PER_ORGANIZATION: usize = 100;
/// Sockets one client (an API key, or a user's sessions) may hold open on
/// an instance.
pub const WS_MAX_PER_CLIENT: usize = 10;
/// How often an open socket's credentials are checked again, so a revoked
/// key, an ended session or a member who left stops receiving updates.
pub const WS_REAUTH_INTERVAL: Duration = Duration::from_secs(60);

pub struct WsConfig {
	pub max_per_organization: usize,
	pub max_per_client: usize,
	pub reauth_interval: Duration,
	/// Origins a cookie-authenticated upgrade may come from: `BASE_URL`'s
	/// (the dashboard is served under it) plus `WS_ALLOWED_ORIGINS`
	/// (comma-separated), e.g. a dashboard on its own origin. Lowercase,
	/// without a trailing slash.
	pub allowed_origins: Vec<String>,
}

impl WsConfig {
	fn from_env(base_url: &str) -> Self {
		let extra = env_opt("WS_ALLOWED_ORIGINS").unwrap_or_default();
		let allowed_origins = std::iter::once(base_url)
			.chain(extra.split(','))
			.filter_map(origin_of)
			.collect();
		Self {
			max_per_organization: WS_MAX_PER_ORGANIZATION,
			max_per_client: WS_MAX_PER_CLIENT,
			reauth_interval: WS_REAUTH_INTERVAL,
			allowed_origins,
		}
	}

	/// Whether a browser `Origin` header value is one of ours.
	pub fn allows_origin(&self, origin: &str) -> bool {
		origin_of(origin).is_some_and(|origin| self.allowed_origins.contains(&origin))
	}
}

/// `scheme://host[:port]` of a URL or origin, lowercase; `None` for
/// anything else (including the literal `null` origin).
pub fn origin_of(url: &str) -> Option<String> {
	let url = url.trim().to_ascii_lowercase();
	let (scheme, rest) = url.split_once("://")?;
	let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
	if !matches!(scheme, "http" | "https") || host.is_empty() {
		return None;
	}
	Some(format!("{scheme}://{host}"))
}

impl Config {
	pub fn from_env() -> Self {
		let base_url = env_or("BASE_URL", "https://local.reloop.sh");
		Self {
			port: env_parse("PORT", 8016),
			node_env: env_or("NODE_ENV", "development"),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			ws: WsConfig::from_env(&base_url),
			base_url,
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			email_retention_mode: env_or("EMAIL_RETENTION_MODE", "dry-run"),
			onboarding_test_domain: env_opt("ONBOARDING_TEST_DOMAIN")
				.map(|domain| domain.trim().to_ascii_lowercase())
				.filter(|domain| !domain.is_empty()),
			app_name: resolve_app_name(env_opt("APP_NAME").as_deref()),
		}
	}

	/// `onboarding@<ONBOARDING_TEST_DOMAIN>`, the platform's onboarding
	/// sender (`ONBOARDING_TEST_LOCAL_PART` in the email service).
	pub fn onboarding_sender(&self) -> Option<String> {
		let domain = self.onboarding_test_domain.as_deref()?;
		Some(format!("onboarding@{domain}"))
	}

	/// The audit log's `environment` field.
	pub fn environment(&self) -> &'static str {
		if self.node_env == "production" {
			"production"
		} else {
			"development"
		}
	}
}

pub const DEFAULT_APP_NAME: &str = "Reloop";

/// `resolveAppName` from `@reloop/brand`.
pub fn resolve_app_name(value: Option<&str>) -> String {
	let name = value.map(|value| {
		let trimmed = value.trim();
		strip_self_hosted_prefix(trimmed).trim().to_string()
	});
	match name {
		Some(name) if !name.is_empty() && !name.eq_ignore_ascii_case(DEFAULT_APP_NAME) => {
			format!("Self-hosted {DEFAULT_APP_NAME} × {name}")
		}
		_ => DEFAULT_APP_NAME.to_string(),
	}
}

/// Removes a leading `self-hosted reloop ×` (any case, flexible spaces).
fn strip_self_hosted_prefix(value: &str) -> &str {
	static PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
		regex::Regex::new(r"(?i)^self-hosted\s+reloop\s*×\s*").unwrap()
	});
	match PREFIX.find(value) {
		Some(found) => &value[found.end()..],
		None => value,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn websocket_origins_come_from_base_url_and_the_allow_list() {
		assert_eq!(
			origin_of("https://Reloop.sh/dashboard/x").as_deref(),
			Some("https://reloop.sh")
		);
		assert_eq!(
			origin_of("http://localhost:3000").as_deref(),
			Some("http://localhost:3000")
		);
		for not_an_origin in ["null", "", "reloop.sh", "ftp://reloop.sh", "https://"] {
			assert_eq!(origin_of(not_an_origin), None, "{not_an_origin}");
		}
		let ws = WsConfig {
			allowed_origins: vec!["https://reloop.sh".into()],
			..WsConfig::from_env("https://reloop.sh")
		};
		assert!(ws.allows_origin("https://reloop.sh"));
		assert!(ws.allows_origin("HTTPS://RELOOP.SH/"));
		assert!(!ws.allows_origin("https://reloop.sh.evil.test"));
		assert!(!ws.allows_origin("http://reloop.sh"));
		assert!(!ws.allows_origin("null"));
	}

	#[test]
	fn app_name_matches_brand() {
		assert_eq!(resolve_app_name(None), "Reloop");
		assert_eq!(resolve_app_name(Some("  ")), "Reloop");
		assert_eq!(resolve_app_name(Some("reloop")), "Reloop");
		assert_eq!(resolve_app_name(Some("Acme")), "Self-hosted Reloop × Acme");
		assert_eq!(
			resolve_app_name(Some("Self-hosted Reloop × Acme")),
			"Self-hosted Reloop × Acme"
		);
	}
}
