//! SQL for Domain Connect (group `verify`). Discover and apply-url read the
//! domain with `shared::rows::{find_domain, find_domain_with_records}`.

use sqlx::PgPool;

/// The callback's lookup: the organization of a live domain, by id only
/// (`findFirst({ where: id, deletedAt IS NULL })`).
pub async fn live_domain_organization(
	db: &PgPool,
	domain_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"SELECT organization_id FROM domain WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
	)
	.bind(domain_id)
	.fetch_optional(db)
	.await
}
