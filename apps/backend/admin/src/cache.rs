//! The service's Redis cache (`utils/redis.ts`: `new RedisCache("admin",
//! 86400)`), so keys are `admin:<key>` exactly as the TS service wrote them
//! (`admin:slack:signin:<email>`, `admin:slack:abuse:<orgId>`).

use reloop_service::cache::{Redis, RedisCache};

pub const PREFIX: &str = "admin";
/// Default TTL of a value written without one (one day).
pub const DEFAULT_TTL_SECONDS: u64 = 86_400;

pub fn open(redis: &Redis) -> RedisCache {
	redis.cache(PREFIX, DEFAULT_TTL_SECONDS)
}

/// Whether this call is the first to see `key` within `ttl_seconds`
/// (Slack alert de-duplication). One atomic `SET NX EX`, where TS did a
/// `GET` then a `SET` and let concurrent duplicates through. Fails open
/// (`true`): a Redis outage sends a duplicate alert rather than none.
pub async fn first_within(cache: &RedisCache, key: &str, ttl_seconds: u64) -> bool {
	match cache.claim(key, ttl_seconds).await {
		Ok(first) => first,
		Err(error) => {
			tracing::warn!(error = %format!("{error:#}"), "Redis dedup check failed; sending anyway");
			true
		}
	}
}
