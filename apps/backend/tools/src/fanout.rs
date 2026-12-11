//! Result cache and request coalescing for expensive anonymous lookups, a
//! port of `cachedFanout` / `cachedStatusTool` (`lib/fanout.ts`).
//!
//! A tool that fans out to many DNS queries runs at most once per input per
//! TTL:
//! 1. a cached result in Redis (`tools:cache:<tool>:<sha256(input)[..32]>`)
//!    is served without touching DNS;
//! 2. concurrent identical requests in this process share one run;
//! 3. a miss is charged to the global DNS budget first (503 when spent);
//! 4. errors are never cached (all waiters of that run get the error).
//!
//! Redis calls have a 250 ms deadline; a slow or down Redis is a miss and
//! the cache write is skipped, never an error.
//!
//! The Redis value shape is shared with the TS service during cutover, so
//! each tool must use the same [`CacheShape`] its TS route used.

use std::{
	collections::HashMap,
	future::Future,
	sync::{Arc, Mutex},
	time::Duration,
};

use reloop_dns::GlobalBudget;
use reloop_service::{ApiError, ApiResult, cache::RedisCache};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;

use crate::errors;

const REDIS_DEADLINE: Duration = Duration::from_millis(250);

/// Results larger than this are served but not cached.
const MAX_CACHED_BYTES: usize = 512 * 1024;

/// How a tool's result is stored, matching its TS route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheShape {
	/// The response body itself (`cachedFanout`: blocklist-check,
	/// domain-reputation).
	Body,
	/// `{"body": ..., "status"?: n}` (`cachedStatusTool`: auth-checker,
	/// spoof-checker, who-sends, domain-age, lookalike-watch).
	StatusEnvelope,
}

/// One cached tool.
#[derive(Debug, Clone, Copy)]
pub struct FanoutSpec {
	/// Cache key namespace, e.g. `"auth-checker"` (same as TS).
	pub tool: &'static str,
	pub ttl_seconds: u64,
	/// Approximate DNS queries a miss costs (`config::limits::dns_cost`).
	pub dns_cost: i64,
	pub shape: CacheShape,
}

type Flight = Arc<OnceCell<Result<Value, ApiError>>>;

#[derive(Clone)]
pub struct Fanout {
	/// The `tools` RedisCache (keys `tools:<key>`).
	cache: RedisCache,
	budget: GlobalBudget,
	in_flight: Arc<Mutex<HashMap<String, Flight>>>,
}

/// `cache:<tool>:<first 32 hex of sha256(lowercased, trimmed input)>`.
pub fn cache_key(tool: &str, input: &str) -> String {
	let digest = Sha256::digest(input.trim().to_lowercase().as_bytes());
	format!("cache:{tool}:{}", &hex::encode(digest)[..32])
}

fn decode<T: DeserializeOwned>(shape: CacheShape, stored: Value) -> Option<T> {
	let body = match shape {
		CacheShape::Body => stored,
		CacheShape::StatusEnvelope => {
			let mut stored = stored;
			// TS never caches error statuses; treat one as a miss anyway.
			if stored
				.get("status")
				.and_then(Value::as_u64)
				.is_some_and(|status| status >= 400)
			{
				return None;
			}
			stored.get_mut("body").map(Value::take)?
		}
	};
	if body.is_null() {
		return None;
	}
	serde_json::from_value(body).ok()
}

fn encode(shape: CacheShape, body: &Value) -> Value {
	match shape {
		CacheShape::Body => body.clone(),
		CacheShape::StatusEnvelope => json!({ "body": body }),
	}
}

/// Removes the flight from the map when the last interested caller is done
/// (or was cancelled), so a dropped request never leaves a stale entry.
struct FlightGuard<'a> {
	map: &'a Mutex<HashMap<String, Flight>>,
	key: String,
	flight: Flight,
}

impl Drop for FlightGuard<'_> {
	fn drop(&mut self) {
		let Ok(mut map) = self.map.lock() else {
			return;
		};
		let ours = map
			.get(&self.key)
			.is_some_and(|current| Arc::ptr_eq(current, &self.flight));
		// 2 = the map's reference + ours: nobody else is waiting on it.
		if ours && (self.flight.initialized() || Arc::strong_count(&self.flight) <= 2) {
			map.remove(&self.key);
		}
	}
}

impl Fanout {
	pub fn new(cache: RedisCache, budget: GlobalBudget) -> Self {
		Self {
			cache,
			budget,
			in_flight: Arc::default(),
		}
	}

	/// Serves `input`'s result for `spec` from the cache, a shared in-flight
	/// run, or a new run of `run` (charged to the DNS budget first).
	///
	/// `input` is the cache identity: include every parameter that changes
	/// the result (auth-checker uses `"<domain>|<selector>"`). Validate input
	/// **before** calling this, so empty or invalid input is neither charged
	/// nor coalesced (as the TS routes do).
	pub async fn run<T, F, Fut>(&self, spec: FanoutSpec, input: &str, run: F) -> ApiResult<T>
	where
		T: Serialize + DeserializeOwned,
		F: FnOnce() -> Fut,
		Fut: Future<Output = ApiResult<T>>,
	{
		let key = cache_key(spec.tool, input);

		if let Ok(Ok(Some(stored))) =
			tokio::time::timeout(REDIS_DEADLINE, self.cache.get_strict::<Value>(&key)).await
			&& let Some(hit) = decode::<T>(spec.shape, stored)
		{
			return Ok(hit);
		}

		let flight = {
			let mut map = self.in_flight.lock().map_err(ApiError::internal)?;
			map.entry(key.clone()).or_default().clone()
		};
		let guard = FlightGuard {
			map: &self.in_flight,
			key: key.clone(),
			flight: flight.clone(),
		};

		let outcome = flight
			.get_or_init(|| async {
				self.budget
					.charge(spec.dns_cost)
					.await
					.map_err(errors::busy)?;
				let body = serde_json::to_value(run().await?).map_err(ApiError::internal)?;
				self.store(spec, &key, &body);
				Ok(body)
			})
			.await
			.clone();
		drop(guard);

		serde_json::from_value(outcome?).map_err(ApiError::internal)
	}

	/// Fire-and-forget cache write.
	fn store(&self, spec: FanoutSpec, key: &str, body: &Value) {
		let value = encode(spec.shape, body);
		let Ok(raw) = serde_json::to_string(&value) else {
			return;
		};
		if raw.len() > MAX_CACHED_BYTES {
			return;
		}
		let cache = self.cache.clone();
		let key = key.to_string();
		tokio::spawn(async move {
			let write = cache.set_raw(&key, &raw, spec.ttl_seconds);
			if let Ok(Err(error)) = tokio::time::timeout(REDIS_DEADLINE, write).await {
				tracing::debug!(error = %error, "Fanout cache write failed");
			}
		});
	}

	#[cfg(test)]
	fn in_flight_len(&self) -> usize {
		self.in_flight.lock().unwrap().len()
	}
}

#[cfg(test)]
mod tests {
	use std::sync::atomic::{AtomicUsize, Ordering};

	use reloop_service::cache::Redis;

	use super::*;

	const SPEC: FanoutSpec = FanoutSpec {
		tool: "test-tool",
		ttl_seconds: 60,
		dns_cost: 1,
		shape: CacheShape::StatusEnvelope,
	};

	fn offline() -> Fanout {
		let redis = Redis::open("redis://127.0.0.1:1").unwrap();
		Fanout::new(redis.cache("tools", 60), GlobalBudget::dns(redis, 100))
	}

	#[test]
	fn keys_match_the_ts_digest() {
		// sha256("example.com") = a379a6f6eeafb9a55e378c118034e2751e682fab9f2d30ab13d2125586ce1947
		assert_eq!(
			cache_key("auth-checker", "  Example.COM "),
			"cache:auth-checker:a379a6f6eeafb9a55e378c118034e275"
		);
	}

	#[test]
	fn envelopes_round_trip_and_error_statuses_miss() {
		let body = json!({"domain": "x.com"});
		let stored = encode(CacheShape::StatusEnvelope, &body);
		assert_eq!(stored, json!({"body": {"domain": "x.com"}}));
		assert_eq!(
			decode::<Value>(CacheShape::StatusEnvelope, stored),
			Some(body.clone())
		);
		assert_eq!(
			decode::<Value>(
				CacheShape::StatusEnvelope,
				json!({"body": {"m": 1}, "status": 400})
			),
			None
		);
		assert_eq!(
			decode::<Value>(CacheShape::StatusEnvelope, json!({"other": 1})),
			None
		);
		assert_eq!(decode::<Value>(CacheShape::Body, body.clone()), Some(body));
	}

	/// Redis down: no cache, budget fails open, concurrent callers share one run.
	#[tokio::test]
	async fn concurrent_callers_share_one_run() {
		let fanout = offline();
		let runs = Arc::new(AtomicUsize::new(0));
		let call = || {
			let runs = runs.clone();
			let fanout = fanout.clone();
			async move {
				fanout
					.run(SPEC, "example.com", || async move {
						runs.fetch_add(1, Ordering::SeqCst);
						tokio::time::sleep(Duration::from_millis(100)).await;
						Ok(json!({"n": 1}))
					})
					.await
			}
		};
		let results = futures_join(10, call).await;
		assert!(
			results
				.iter()
				.all(|r| r.as_ref().unwrap() == &json!({"n": 1}))
		);
		assert_eq!(runs.load(Ordering::SeqCst), 1);
		assert_eq!(fanout.in_flight_len(), 0);
	}

	#[tokio::test]
	async fn errors_reach_every_waiter_and_are_not_kept() {
		let fanout = offline();
		let err: ApiResult<Value> = fanout
			.run(SPEC, "bad", || async { Err(ApiError::new(400, "nope")) })
			.await;
		assert_eq!(err.unwrap_err().status.as_u16(), 400);
		assert_eq!(fanout.in_flight_len(), 0);
		let ok: Value = fanout
			.run(SPEC, "bad", || async { Ok(json!(1)) })
			.await
			.unwrap();
		assert_eq!(ok, json!(1));
	}

	#[tokio::test]
	async fn cancelled_callers_leave_no_entry() {
		let fanout = offline();
		let slow = fanout.run(SPEC, "slow", || async {
			tokio::time::sleep(Duration::from_secs(5)).await;
			Ok(json!(1))
		});
		assert!(
			tokio::time::timeout(Duration::from_millis(20), slow)
				.await
				.is_err()
		);
		assert_eq!(fanout.in_flight_len(), 0);
	}

	async fn futures_join<F, Fut>(n: usize, f: F) -> Vec<Fut::Output>
	where
		F: Fn() -> Fut,
		Fut: Future + Send + 'static,
		Fut::Output: Send + 'static,
	{
		let handles: Vec<_> = (0..n).map(|_| tokio::spawn(f())).collect();
		let mut out = Vec::with_capacity(n);
		for handle in handles {
			out.push(handle.await.unwrap());
		}
		out
	}
}
