use std::time::Duration;

use sqlx::{PgPool, postgres::PgPoolOptions};

/// Pool size when `PG_POOL_MAX` is unset. Services that run background
/// workers next to their API (workflow, campaigns) should set it higher.
const DEFAULT_POOL_MAX: u32 = 10;

fn pool_max(raw: Option<&str>) -> u32 {
	raw.and_then(|v| v.trim().parse::<u32>().ok())
		.filter(|n| (1..=200).contains(n))
		.unwrap_or(DEFAULT_POOL_MAX)
}

/// Lazily connected pool: the service boots even when Postgres is down, and
/// `/health` reports the outage. Size comes from `PG_POOL_MAX` (1..=200).
pub fn connect_lazy(url: &str) -> anyhow::Result<PgPool> {
	Ok(PgPoolOptions::new()
		.max_connections(pool_max(std::env::var("PG_POOL_MAX").ok().as_deref()))
		.acquire_timeout(Duration::from_secs(10))
		.connect_lazy(url)?)
}

pub async fn ping(pool: &PgPool) -> anyhow::Result<()> {
	sqlx::query("SELECT 1 as test").execute(pool).await?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::pool_max;

	#[test]
	fn pool_size_is_bounded() {
		assert_eq!(pool_max(None), 10);
		assert_eq!(pool_max(Some("40")), 40);
		assert_eq!(pool_max(Some(" 25 ")), 25);
		assert_eq!(pool_max(Some("0")), 10);
		assert_eq!(pool_max(Some("5000")), 10);
		assert_eq!(pool_max(Some("lots")), 10);
	}
}
