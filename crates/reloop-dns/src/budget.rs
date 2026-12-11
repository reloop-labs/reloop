//! Global (all callers, all instances) usage budgets in Redis, a port of
//! `chargeGlobalBudget` in `tools/src/lib/fanout.ts`.
//!
//! Anonymous tools fan out to hundreds of DNS queries per request, and
//! per-IP limits don't bound that when callers rotate IPs. A budget charges
//! an approximate cost against `budget:<name>:<window index>` (a raw,
//! unprefixed key, shared with the TS service during cutover) and refuses
//! once the window is spent. The window index is in the key, so a counter
//! that lost its TTL can never lock the budget beyond its own window.
//!
//! DNS budgets fail open when Redis is slow or down (a Redis blip must not
//! take the tools down); money budgets (Gemini) fail closed.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use redis::AsyncCommands;
use reloop_service::cache::Redis;

/// Redis calls get this long, then the budget fails open or closed.
const REDIS_DEADLINE: Duration = Duration::from_millis(250);

/// The global DNS budget's name (`budget:dns:<minute>`).
pub const DNS_BUDGET: &str = "dns";

/// Why a charge was refused. Map both to a 503 (`errors::busy` in tools).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BudgetError {
	/// The window is spent; retry after this many seconds.
	#[error("global usage budget exhausted; retry in {retry_after}s")]
	Exhausted { retry_after: i64 },
	/// Redis could not confirm there is budget left (fail-closed budgets).
	#[error("global usage budget unavailable")]
	Unavailable,
}

/// One named budget: `limit` units per `window_seconds`.
#[derive(Clone)]
pub struct GlobalBudget {
	redis: Redis,
	name: &'static str,
	limit: i64,
	window_seconds: i64,
	fail_closed: bool,
}

/// `(key, seconds until the window ends)` at `now_seconds`.
fn window_key(name: &str, window_seconds: i64, now_seconds: i64) -> (String, i64) {
	let window = window_seconds.max(1);
	let index = now_seconds.div_euclid(window);
	(
		format!("budget:{name}:{index}"),
		window - now_seconds.rem_euclid(window),
	)
}

fn now_seconds() -> i64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

impl GlobalBudget {
	/// A budget that lets requests through when Redis is unavailable.
	pub fn fail_open(redis: Redis, name: &'static str, limit: i64, window_seconds: i64) -> Self {
		Self {
			redis,
			name,
			limit,
			window_seconds,
			fail_closed: false,
		}
	}

	/// A budget that refuses when Redis is unavailable (spend ceilings).
	pub fn fail_closed(redis: Redis, name: &'static str, limit: i64, window_seconds: i64) -> Self {
		Self {
			fail_closed: true,
			..Self::fail_open(redis, name, limit, window_seconds)
		}
	}

	/// The global DNS query budget: `per_minute` queries a minute
	/// (`TOOLS_DNS_QUERIES_PER_MINUTE`), failing open.
	pub fn dns(redis: Redis, per_minute: i64) -> Self {
		Self::fail_open(redis, DNS_BUDGET, per_minute, 60)
	}

	pub fn limit(&self) -> i64 {
		self.limit
	}

	/// Charges `cost` units. `cost <= 0` is free and never touches Redis.
	pub async fn charge(&self, cost: i64) -> Result<(), BudgetError> {
		if cost <= 0 {
			return Ok(());
		}
		let (key, retry_after) = window_key(self.name, self.window_seconds, now_seconds());
		let window = self.window_seconds;
		let charge = async {
			let mut conn = self.redis.conn().await?;
			let total: i64 = conn.incr(&key, cost).await?;
			if total == cost {
				let _: bool = conn.expire(&key, window * 2).await?;
			}
			redis::RedisResult::Ok(total)
		};
		let used = match tokio::time::timeout(REDIS_DEADLINE, charge).await {
			Ok(Ok(used)) => used,
			outcome => {
				let error = match outcome {
					Ok(Err(error)) => error.to_string(),
					_ => "timed out".to_string(),
				};
				tracing::error!(
					budget = self.name,
					error,
					fail_closed = self.fail_closed,
					"Global budget unavailable"
				);
				return if self.fail_closed {
					Err(BudgetError::Unavailable)
				} else {
					Ok(())
				};
			}
		};
		if used > self.limit {
			tracing::warn!(
				budget = self.name,
				used,
				limit = self.limit,
				"Global budget exhausted"
			);
			return Err(BudgetError::Exhausted { retry_after });
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn window_keys_roll_over() {
		assert_eq!(window_key("dns", 60, 120), ("budget:dns:2".into(), 60));
		assert_eq!(window_key("dns", 60, 179), ("budget:dns:2".into(), 1));
		assert_eq!(
			window_key("gemini-rewrite", 86_400, 86_400 * 3 + 10),
			("budget:gemini-rewrite:3".into(), 86_390)
		);
	}

	fn dead_redis() -> Redis {
		Redis::open("redis://127.0.0.1:1").unwrap()
	}

	#[tokio::test]
	async fn fails_open_or_closed_without_redis() {
		assert_eq!(GlobalBudget::dns(dead_redis(), 10).charge(1).await, Ok(()));
		assert_eq!(
			GlobalBudget::fail_closed(dead_redis(), "gemini", 10, 86_400)
				.charge(1)
				.await,
			Err(BudgetError::Unavailable)
		);
		// Free charges never need Redis.
		assert_eq!(
			GlobalBudget::fail_closed(dead_redis(), "gemini", 10, 86_400)
				.charge(0)
				.await,
			Ok(())
		);
	}

	#[tokio::test]
	async fn counts_in_local_redis() {
		let redis = Redis::open("redis://:reloop123@localhost:6379").unwrap();
		if redis.ping().await.is_err() {
			eprintln!("skipping: Redis not reachable");
			return;
		}
		let name: &'static str = Box::leak(
			format!("reloop-dns-test-{}", hex::encode(rand::random::<[u8; 6]>())).into_boxed_str(),
		);
		let budget = GlobalBudget::fail_closed(redis.clone(), name, 5, 60);
		assert_eq!(budget.charge(3).await, Ok(()));
		assert_eq!(budget.charge(2).await, Ok(()));
		assert!(matches!(
			budget.charge(1).await,
			Err(BudgetError::Exhausted { retry_after }) if (1..=60).contains(&retry_after)
		));
		let (key, _) = window_key(name, 60, now_seconds());
		let ttl = redis.ttl(&key).await.unwrap();
		assert!((1..=120).contains(&ttl), "{ttl}");
		let _: () = redis.conn().await.unwrap().del(&key).await.unwrap();
	}
}
