//! Stricter per-route limits on top of the global [`super::rate_limit`], for
//! sensitive routes such as API key management.
//!
//! The handler builds the bucket key (e.g.
//! `rate-limit:mgmt:<namespace>:<organizationId>:<actor>`, raw and
//! unprefixed like the TypeScript service's keys), calls
//! [`check_route_limit`], always sets [`RouteLimitOutcome::headers`] and
//! returns [`RouteLimitOutcome::error`] when limited. Fails open when Redis is
//! slow or down: losing a limit beats rejecting every management request.

use std::time::Duration;

use super::rate_limit::{consume, rate_limit_headers};
use crate::{cache::Redis, error::ApiError};

const REDIS_DEADLINE: Duration = Duration::from_millis(250);

/// A fixed-window limit for one group of routes.
#[derive(Debug, Clone, Copy)]
pub struct RouteLimit {
	pub namespace: &'static str,
	pub max: i64,
	pub window_seconds: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteLimitOutcome {
	pub limited: bool,
	pub remaining: i64,
	/// Seconds until the window resets (at least 1 when limited).
	pub retry_after: i64,
}

impl RouteLimitOutcome {
	/// `ratelimit-*` / `x-ratelimit-*` headers, plus `retry-after` when limited.
	/// They overwrite the global limiter's, as the TS route macro did.
	pub fn headers(&self, limit: &RouteLimit) -> Vec<(&'static str, String)> {
		let reset = if self.retry_after > 0 {
			self.retry_after
		} else {
			limit.window_seconds
		};
		rate_limit_headers(
			limit.max,
			self.remaining,
			reset,
			self.limited.then_some(self.retry_after),
		)
	}

	/// The 429 body. It carries `retryAfter` like the TypeScript response.
	pub fn error(&self, limit: &RouteLimit) -> ApiError {
		ApiError::new(429, "Too many requests")
			.why(format!(
				"You have exceeded the limit of {} requests per {}s window for this operation.",
				limit.max, limit.window_seconds
			))
			.fix(format!(
				"Wait {} second(s) before retrying.",
				self.retry_after
			))
			.retry_after(self.retry_after)
	}

	fn open(limit: &RouteLimit) -> Self {
		Self {
			limited: false,
			remaining: limit.max,
			retry_after: limit.window_seconds,
		}
	}
}

fn outcome(count: i64, ttl: i64, limit: &RouteLimit) -> RouteLimitOutcome {
	if count > limit.max {
		return RouteLimitOutcome {
			limited: true,
			remaining: 0,
			retry_after: ttl.max(1),
		};
	}
	RouteLimitOutcome {
		limited: false,
		remaining: (limit.max - count).max(0),
		retry_after: if ttl > 0 { ttl } else { limit.window_seconds },
	}
}

/// Counts one request against `key` (a raw Redis key) and reports whether it
/// is over `limit`.
pub async fn check_route_limit(redis: &Redis, key: &str, limit: &RouteLimit) -> RouteLimitOutcome {
	match tokio::time::timeout(REDIS_DEADLINE, consume(redis, key, limit.window_seconds)).await {
		Ok(Ok((count, ttl))) => outcome(count, ttl, limit),
		Ok(Err(error)) => {
			tracing::error!(namespace = limit.namespace, error = %error, "Rate limiter Redis error — failing open");
			RouteLimitOutcome::open(limit)
		}
		Err(_) => {
			tracing::error!(
				namespace = limit.namespace,
				"Rate limiter Redis timed out — failing open"
			);
			RouteLimitOutcome::open(limit)
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const LIMIT: RouteLimit = RouteLimit {
		namespace: "test",
		max: 2,
		window_seconds: 60,
	};

	#[test]
	fn outcome_matches_the_ts_limiter() {
		assert_eq!(
			outcome(1, 60, &LIMIT),
			RouteLimitOutcome {
				limited: false,
				remaining: 1,
				retry_after: 60
			}
		);
		assert_eq!(outcome(2, 0, &LIMIT).retry_after, 60);
		assert_eq!(
			outcome(3, 0, &LIMIT),
			RouteLimitOutcome {
				limited: true,
				remaining: 0,
				retry_after: 1
			}
		);
	}

	#[test]
	fn limited_response_shape() {
		let limited = outcome(3, 42, &LIMIT);
		let headers = limited.headers(&LIMIT);
		assert!(headers.contains(&("ratelimit-limit", "2".into())));
		assert!(headers.contains(&("ratelimit-remaining", "0".into())));
		assert!(headers.contains(&("retry-after", "42".into())));
		let body = serde_json::to_value(&*limited.error(&LIMIT).body).unwrap();
		assert_eq!(body["code"], "rate_limited");
		assert_eq!(body["retryAfter"], 42);
		assert_eq!(body["fix"], "Wait 42 second(s) before retrying.");
		assert!(
			!outcome(1, 42, &LIMIT)
				.headers(&LIMIT)
				.iter()
				.any(|(n, _)| *n == "retry-after")
		);
	}

	#[tokio::test]
	async fn fails_open_without_redis() {
		let redis = Redis::open("redis://127.0.0.1:1").unwrap();
		let result = check_route_limit(&redis, "rate-limit:mgmt:test:org", &LIMIT).await;
		assert_eq!(result, RouteLimitOutcome::open(&LIMIT));
	}

	#[tokio::test]
	async fn counts_in_local_redis() {
		let redis = Redis::open("redis://:reloop123@localhost:6379").unwrap();
		if redis.ping().await.is_err() {
			eprintln!("skipping: Redis not reachable");
			return;
		}
		let key = format!(
			"rate-limit:mgmt:reloop-service-test:{}",
			hex::encode(rand::random::<[u8; 8]>())
		);
		let first = check_route_limit(&redis, &key, &LIMIT).await;
		assert_eq!((first.limited, first.remaining), (false, 1));
		check_route_limit(&redis, &key, &LIMIT).await;
		let third = check_route_limit(&redis, &key, &LIMIT).await;
		assert!(third.limited);
		assert!((1..=60).contains(&third.retry_after));
		let _: () = redis::AsyncCommands::del(&mut redis.conn().await.unwrap(), &key)
			.await
			.unwrap();
	}
}
