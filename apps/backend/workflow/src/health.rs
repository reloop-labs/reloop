//! `/health` is public, so it answers from a short shared cache
//! (`reloop_service::health::CachedCheck`): at most one dependency check
//! runs at a time. The TS route hit Redis and Postgres on every call.

use std::{sync::Arc, time::Duration};

use reloop_service::health::CachedCheck;

/// How long a check result is served.
pub const HEALTH_TTL: Duration = Duration::from_secs(5);

/// `Ok(elapsed)` or the name of the dependency that failed.
pub type HealthResult = Result<Duration, &'static str>;

pub type HealthCache = Arc<CachedCheck<HealthResult>>;

pub fn cache() -> HealthCache {
	Arc::new(CachedCheck::new(HEALTH_TTL))
}
