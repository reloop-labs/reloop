//! Every SQL query the search route runs. Patterns come from
//! `crate::extract::contains_pattern` and are matched with `ESCAPE '\'`.

use sqlx::PgPool;

use super::models::{SearchDomainItem, SearchOrganizationItem, SearchUserItem};

pub async fn users(db: &PgPool, pattern: &str, limit: i64) -> sqlx::Result<Vec<SearchUserItem>> {
	sqlx::query_as(
		r#"SELECT id, name, email, role::text AS role, coalesce(banned, false) AS banned
		FROM "user"
		WHERE email ILIKE $1 ESCAPE '\' OR name ILIKE $1 ESCAPE '\'
		ORDER BY created_at DESC
		LIMIT $2"#,
	)
	.bind(pattern)
	.bind(limit)
	.fetch_all(db)
	.await
}

pub async fn organizations(
	db: &PgPool,
	pattern: &str,
	limit: i64,
) -> sqlx::Result<Vec<SearchOrganizationItem>> {
	sqlx::query_as(
		r#"SELECT id, name, slug, status::text AS status
		FROM organization
		WHERE name ILIKE $1 ESCAPE '\' OR slug ILIKE $1 ESCAPE '\'
		ORDER BY created_at DESC
		LIMIT $2"#,
	)
	.bind(pattern)
	.bind(limit)
	.fetch_all(db)
	.await
}

pub async fn domains(
	db: &PgPool,
	pattern: &str,
	limit: i64,
) -> sqlx::Result<Vec<SearchDomainItem>> {
	sqlx::query_as(
		r#"SELECT d.id, d.domain, d.status::text AS status, d.organization_id,
			o.name AS organization_name
		FROM domain d
		JOIN organization o ON o.id = d.organization_id
		WHERE d.deleted_at IS NULL AND d.domain ILIKE $1 ESCAPE '\'
		ORDER BY d.created_at DESC
		LIMIT $2"#,
	)
	.bind(pattern)
	.bind(limit)
	.fetch_all(db)
	.await
}
