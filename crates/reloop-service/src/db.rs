use std::time::Duration;

use sqlx::{PgPool, postgres::PgPoolOptions};

/// Lazily connected pool: the service boots even when Postgres is down, and
/// `/health` reports the outage.
pub fn connect_lazy(url: &str) -> anyhow::Result<PgPool> {
	Ok(PgPoolOptions::new()
		.max_connections(10)
		.acquire_timeout(Duration::from_secs(10))
		.connect_lazy(url)?)
}

pub async fn ping(pool: &PgPool) -> anyhow::Result<()> {
	sqlx::query("SELECT 1 as test").execute(pool).await?;
	Ok(())
}
