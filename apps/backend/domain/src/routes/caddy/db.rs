//! SQL for the Caddy ask (group `verify`).

use sqlx::PgPool;

/// Whether an active domain with a verified tracking CNAME serves
/// `hostname` (`{trackingSubdomain}.{domain}`, lowercased).
pub async fn is_active_tracking_host(db: &PgPool, hostname: &str) -> sqlx::Result<bool> {
	let row: Option<String> = sqlx::query_scalar(
		"SELECT id FROM domain \
		 WHERE lower(tracking_subdomain || '.' || domain) = $1 \
		 AND status = 'active' AND is_tracking_domain = true AND deleted_at IS NULL \
		 LIMIT 1",
	)
	.bind(hostname)
	.fetch_optional(db)
	.await?;
	Ok(row.is_some())
}
