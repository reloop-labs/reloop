//! The dependency check behind the public `/health`, answered from a short
//! cache ([`CachedCheck`]) so unauthenticated callers cannot turn it into
//! load on Redis and Postgres; concurrent callers share one in-flight check.

use std::time::Duration;

pub use reloop_service::health::CachedCheck;

/// How long a result is reused.
pub const HEALTH_CACHE_TTL: Duration = Duration::from_secs(5);

/// `Ok(response time)` or the name of the dependency that is down.
pub type HealthOutcome = Result<Duration, &'static str>;

pub type HealthCache = CachedCheck<HealthOutcome>;

pub fn new_cache() -> HealthCache {
	CachedCheck::new(HEALTH_CACHE_TTL)
}
