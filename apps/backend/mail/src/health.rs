//! `/health` is public, so it answers from a short shared cache
//! (`reloop_service::health::CachedCheck`). The TS route pinged Redis and
//! Postgres on every call and returned the raw error message.

use std::time::Duration;

use reloop_service::health::CachedCheck;

/// How long a check result is served.
pub const HEALTH_TTL: Duration = Duration::from_secs(5);

/// `Ok(elapsed)` or the name of the dependency that failed.
pub type HealthResult = Result<Duration, &'static str>;

pub type HealthCache = CachedCheck<HealthResult>;

pub fn cache() -> HealthCache {
	CachedCheck::new(HEALTH_TTL)
}
