//! Environment configuration. Names and defaults are the TypeScript
//! service's (`email.config.ts`), so existing `.env` files keep working.
//! Transport variables (`RELOOP_API_KEY`, `SMTP_*`, `MAILPIT_*`,
//! `RELOOP_SENDER_DOMAIN`, `EMAIL_INSECURE_SKIP_TLS_VERIFY`) are read by
//! [`reloop_service::mail::MailerConfig::from_env`].

use std::time::Duration;

use reloop_service::config::{env_or, env_parse};

pub struct Config {
	pub port: u16,
	pub nats_url: String,
	/// Public site origin, without a trailing slash, for links in mail.
	pub base_url: String,
	pub redis_url: String,
	pub pg_url: String,
}

impl Config {
	pub fn from_env() -> Self {
		Self {
			port: env_parse("PORT", 8022),
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
			base_url: env_or("BASE_URL", "https://local.reloop.sh")
				.trim_end_matches('/')
				.to_string(),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
		}
	}
}

/// Redis prefix and default TTL of `RedisCache("email", 30 * 60)`. Keys are
/// `email:<key>` where `<key>` itself starts with `email:`, so stored keys
/// look like `email:email:otp:…`, as the TypeScript service wrote them.
pub const CACHE_PREFIX: &str = "email";
pub const CACHE_TTL: u64 = 30 * 60;

/// Handlers of one subject running at once (`DEFAULT_WORKER_CONCURRENCY`).
/// Each subject has its own slots, so a burst of one kind of mail never
/// starves OTP delivery.
pub const WORKER_CONCURRENCY: usize = 8;
/// Deadline for one handler run (DB + render + send). The mailer's own
/// deadline is shorter; this frees the slot if anything else hangs.
pub const HANDLER_TIMEOUT: Duration = Duration::from_secs(60);
/// `reputation.notice` mails every owner and admin in turn.
pub const REPUTATION_HANDLER_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Backoff while subscribing fails (`startWithRetry`): 1 s doubling to 30 s.
pub const SUBSCRIBE_RETRY_MIN: Duration = Duration::from_secs(1);
pub const SUBSCRIBE_RETRY_MAX: Duration = Duration::from_secs(30);

/// How long one `/health` check answers.
pub const HEALTH_CACHE_TTL: Duration = Duration::from_secs(5);
