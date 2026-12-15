//! A port of `routes/kumomta/check-recipient/check-recipient.guard.ts`
//! (group `mta`). Miss counters live in `state.cache` (`domain:` prefix):
//! `domain:check-recipient:miss:<ip>`.
//!
//! Who may ask whether an address has a mailbox.
//!
//! `/check-recipient` answers "does this address exist?", which is mailbox
//! enumeration if anyone can ask. It exists for the inbound KumoMTA, which
//! today does not send the internal secret (apps/backend/inbound/policy/
//! inbound.lua), so refusing anonymous callers outright would reject all
//! inbound mail. Until the MTA sends the secret:
//!
//! - a caller with the internal secret is trusted and never limited;
//! - a caller with a *wrong* secret is refused (misconfigured or guessing);
//! - an anonymous caller gets a per-IP budget of misses (unknown addresses),
//!   so walking a wordlist stops quickly while mail to real mailboxes keeps
//!   flowing. A 429 makes KumoMTA answer 451, so senders retry, not bounce.
//!
//! Once inbound.lua sends the secret, set CHECK_RECIPIENT_REQUIRE_SECRET=true
//! to refuse anonymous callers entirely.

use reloop_service::{ApiError, cache::RedisCache};
use serde_json::Value;

use crate::internal_secret::is_internal_secret;

/// `MissCounterStore`.
pub trait MissCounterStore: Send + Sync {
	/// `get<number>(key)`; `None` when absent (or unreadable).
	fn get(&self, key: &str) -> impl Future<Output = Option<Value>> + Send;
	/// INCR, setting the TTL on creation. Fails open (returns 1).
	fn increment_with_ttl(&self, key: &str, ttl_seconds: u64) -> impl Future<Output = i64> + Send;
}

impl MissCounterStore for RedisCache {
	async fn get(&self, key: &str) -> Option<Value> {
		RedisCache::get::<Value>(self, key).await
	}

	async fn increment_with_ttl(&self, key: &str, ttl_seconds: u64) -> i64 {
		match RedisCache::increment_with_ttl(self, key, ttl_seconds).await {
			Ok(value) => value,
			Err(error) => {
				tracing::error!(error = %error, "Redis incrementWithTtl error");
				1
			}
		}
	}
}

/// `CheckRecipientGuardOptions`.
pub struct CheckRecipientGuardOptions<S> {
	pub store: S,
	pub require_secret: bool,
	/// Unknown-address lookups allowed per IP per window.
	pub max_misses: i64,
	pub window_seconds: u64,
	/// The configured internal secret (`None` refuses every secret).
	pub internal_secret: Option<String>,
}

/// `CheckRecipientCaller`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckRecipientCaller {
	Internal,
	Anonymous { miss_key: String },
}

/// `missKey(ip)`.
pub fn miss_key(ip: &str) -> String {
	format!("check-recipient:miss:{ip}")
}

fn too_many_misses(window_seconds: u64) -> ApiError {
	ApiError::new(429, "Too many requests")
		.why("Too many lookups of unknown recipients from this address.")
		.fix(format!("Wait {window_seconds} seconds before retrying."))
}

fn unauthorized(why: &str) -> ApiError {
	ApiError::new(401, "Unauthorized")
		.why(why)
		.fix("This endpoint is only for Reloop's own mail servers.")
}

/// JavaScript `Number(value)` for what the counter can hold; `NaN` for
/// anything else (so `NaN >= max` lets the caller through, as in TS).
fn js_number(value: &Value) -> f64 {
	match value {
		Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
		Value::Null => 0.0,
		Value::Bool(b) => f64::from(u8::from(*b)),
		Value::String(s) => {
			let s = s.trim();
			if s.is_empty() {
				0.0
			} else {
				s.parse().unwrap_or(f64::NAN)
			}
		}
		_ => f64::NAN,
	}
}

/// `admitCheckRecipient`: whether this lookup may run. Errors are the 401 /
/// 429; otherwise the caller, so [`record_check_recipient_result`] can
/// charge misses to anonymous callers.
pub async fn admit_check_recipient<S: MissCounterStore>(
	opts: &CheckRecipientGuardOptions<S>,
	secret_header: Option<&str>,
	ip: Option<&str>,
) -> Result<CheckRecipientCaller, ApiError> {
	if let Some(secret_header) = secret_header {
		if is_internal_secret(Some(secret_header), opts.internal_secret.as_deref()) {
			return Ok(CheckRecipientCaller::Internal);
		}
		return Err(unauthorized("Internal secret is not valid"));
	}
	if opts.require_secret {
		return Err(unauthorized("Internal secret required"));
	}
	// No IP at all is unusual (no socket peer); share one bucket rather than
	// letting such callers go unlimited.
	let key = miss_key(ip.unwrap_or("unknown"));
	let misses = opts.store.get(&key).await.map_or(0.0, |v| js_number(&v));
	if misses >= opts.max_misses as f64 {
		return Err(too_many_misses(opts.window_seconds));
	}
	Ok(CheckRecipientCaller::Anonymous { miss_key: key })
}

/// `recordCheckRecipientResult`: charges an anonymous caller for a lookup of
/// an unknown address.
pub async fn record_check_recipient_result<S: MissCounterStore>(
	opts: &CheckRecipientGuardOptions<S>,
	caller: &CheckRecipientCaller,
	allowed: bool,
) {
	let CheckRecipientCaller::Anonymous { miss_key } = caller else {
		return;
	};
	if allowed {
		return;
	}
	opts.store
		.increment_with_ttl(miss_key, opts.window_seconds)
		.await;
}

#[cfg(test)]
pub mod tests {
	use std::{collections::HashMap, sync::Mutex};

	use super::*;

	/// `MemoryCounter` from `check-recipient-guard.test.ts`.
	#[derive(Default)]
	pub struct MemoryCounter {
		pub counts: Mutex<HashMap<String, i64>>,
	}

	impl MissCounterStore for MemoryCounter {
		async fn get(&self, key: &str) -> Option<Value> {
			self.counts
				.lock()
				.unwrap()
				.get(key)
				.map(|n| Value::from(*n))
		}

		async fn increment_with_ttl(&self, key: &str, _ttl_seconds: u64) -> i64 {
			let mut counts = self.counts.lock().unwrap();
			let next = counts.get(key).copied().unwrap_or(0) + 1;
			counts.insert(key.to_string(), next);
			next
		}
	}

	#[test]
	fn counter_values_read_like_javascript_numbers() {
		assert_eq!(js_number(&Value::from(3)), 3.0);
		assert_eq!(js_number(&Value::from("4")), 4.0);
		assert_eq!(js_number(&Value::from("")), 0.0);
		assert!(js_number(&Value::from("x")).is_nan());
		assert_eq!(miss_key("203.0.113.7"), "check-recipient:miss:203.0.113.7");
	}
}
