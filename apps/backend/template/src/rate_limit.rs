//! Fixed-window limits on metered work (`utils/rate-limit.ts`), in Redis
//! under the same raw keys as TS: `template:rl:<rule key>:<window index>`.
//!
//! These guard paid resources (outbound mail), so a Redis failure fails
//! closed with 503 rather than waving the request through.

use reloop_service::{ApiResult, cache::Redis};

use crate::errors;

const KEY_PREFIX: &str = "template:rl";

/// The two raw-key counter operations a limit needs.
pub trait CounterStore: Send + Sync {
	fn increment(&self, raw_key: &str) -> impl Future<Output = anyhow::Result<i64>> + Send;
	fn expire(
		&self,
		raw_key: &str,
		seconds: i64,
	) -> impl Future<Output = anyhow::Result<()>> + Send;
}

impl CounterStore for Redis {
	async fn increment(&self, raw_key: &str) -> anyhow::Result<i64> {
		Ok(self.incr(raw_key).await?)
	}

	async fn expire(&self, raw_key: &str, seconds: i64) -> anyhow::Result<()> {
		Redis::expire(self, raw_key, seconds).await?;
		Ok(())
	}
}

#[derive(Debug, Clone)]
pub struct Rule {
	/// Namespaced identity, e.g. `test-send:org:<orgId>`.
	pub key: String,
	pub max: i64,
	pub window_seconds: i64,
}

/// `hitRateLimit`: counts one hit. The window index is part of the key, so
/// a key that lost its TTL can never block a later window.
pub async fn hit(
	store: &impl CounterStore,
	rule: &Rule,
	now_seconds: i64,
) -> anyhow::Result<(bool, i64)> {
	let window_seconds = rule.window_seconds.max(1);
	let window = now_seconds.div_euclid(window_seconds);
	let raw_key = format!("{KEY_PREFIX}:{}:{window}", rule.key);
	let count = store.increment(&raw_key).await?;
	if count == 1 {
		store.expire(&raw_key, window_seconds + 1).await?;
	}
	let retry_after = ((window + 1) * window_seconds - now_seconds).max(1);
	Ok((count <= rule.max, retry_after))
}

/// `enforceRateLimits`: one unit from every rule; 429 on the first that is
/// exhausted, 503 when the store cannot be reached.
pub async fn enforce(store: &impl CounterStore, what: &str, rules: &[Rule]) -> ApiResult<()> {
	let now = chrono::Utc::now().timestamp();
	for rule in rules {
		let (allowed, retry_after) = hit(store, rule, now).await.map_err(|error| {
			tracing::warn!(error = %format!("{error:#}"), "Rate limiter unavailable");
			errors::rate_limiter_unavailable()
		})?;
		if !allowed {
			return Err(errors::rate_limited(what, retry_after));
		}
	}
	Ok(())
}

#[cfg(test)]
pub mod tests {
	use std::{collections::HashMap, sync::Mutex};

	use super::*;

	/// In-memory counters; `fail` makes every call error like a down Redis.
	#[derive(Default)]
	pub struct MemoryCounters {
		pub counts: Mutex<HashMap<String, i64>>,
		pub expiries: Mutex<HashMap<String, i64>>,
		pub fail: bool,
	}

	impl CounterStore for MemoryCounters {
		async fn increment(&self, raw_key: &str) -> anyhow::Result<i64> {
			anyhow::ensure!(!self.fail, "redis down");
			let mut counts = self.counts.lock().unwrap();
			let count = counts.entry(raw_key.to_string()).or_default();
			*count += 1;
			Ok(*count)
		}

		async fn expire(&self, raw_key: &str, seconds: i64) -> anyhow::Result<()> {
			anyhow::ensure!(!self.fail, "redis down");
			self.expiries
				.lock()
				.unwrap()
				.insert(raw_key.to_string(), seconds);
			Ok(())
		}
	}

	fn rule(max: i64) -> Rule {
		Rule {
			key: "test-send:org:o".into(),
			max,
			window_seconds: 3600,
		}
	}

	#[tokio::test]
	async fn counts_per_window_with_the_ts_keys() {
		let store = MemoryCounters::default();
		let now = 7200 + 100; // window 2
		assert_eq!(hit(&store, &rule(2), now).await.unwrap(), (true, 3500));
		assert!(hit(&store, &rule(2), now).await.unwrap().0);
		assert!(!hit(&store, &rule(2), now).await.unwrap().0);
		assert_eq!(
			store.counts.lock().unwrap()["template:rl:test-send:org:o:2"],
			3
		);
		assert_eq!(
			store.expiries.lock().unwrap()["template:rl:test-send:org:o:2"],
			3601
		);
		// The next window starts over.
		assert!(hit(&store, &rule(2), 3 * 3600).await.unwrap().0);
	}

	#[tokio::test]
	async fn enforce_refuses_with_429_and_fails_closed() {
		let store = MemoryCounters::default();
		assert!(enforce(&store, "test email", &[rule(1)]).await.is_ok());
		let error = enforce(&store, "test email", &[rule(1)]).await.unwrap_err();
		assert_eq!(error.status, 429);
		assert!(error.body.why.unwrap().contains("test email"));

		let down = MemoryCounters {
			fail: true,
			..Default::default()
		};
		let error = enforce(&down, "test email", &[rule(1)]).await.unwrap_err();
		assert_eq!(error.status, 503);
	}
}
