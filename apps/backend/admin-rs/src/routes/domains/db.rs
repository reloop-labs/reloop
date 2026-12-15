//! Every SQL query the domains routes run.

use chrono::NaiveDateTime;
use sqlx::{FromRow, PgConnection, PgExecutor};

use super::models::{DomainItem, DomainStatus};

/// `$1` status (NULL for any), `$2` escaped `ILIKE` pattern (NULL for none).
const FILTER: &str = r#"d.deleted_at IS NULL
	AND ($1::text IS NULL OR d.status::text = $1)
	AND ($2::text IS NULL OR d.domain ILIKE $2 ESCAPE '\')"#;

pub async fn count<'e>(
	executor: impl PgExecutor<'e>,
	status: Option<DomainStatus>,
	pattern: Option<&str>,
) -> sqlx::Result<i64> {
	sqlx::query_scalar(&format!("SELECT count(*) FROM domain d WHERE {FILTER}"))
		.bind(status.map(DomainStatus::as_str))
		.bind(pattern)
		.fetch_one(executor)
		.await
}

pub async fn list<'e>(
	executor: impl PgExecutor<'e>,
	status: Option<DomainStatus>,
	pattern: Option<&str>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<DomainItem>> {
	sqlx::query_as(&format!(
		r#"SELECT d.id, d.domain, d.status::text AS status, d.organization_id,
			o.name AS organization_name, d.system_verified, d.sending_blocked_at,
			d.sending_blocked_message, d.sending_blocked_source, d.created_at
		FROM domain d
		JOIN organization o ON o.id = d.organization_id
		WHERE {FILTER}
		ORDER BY d.created_at DESC, d.id
		LIMIT $3 OFFSET $4"#
	))
	.bind(status.map(DomainStatus::as_str))
	.bind(pattern)
	.bind(limit)
	.bind(offset)
	.fetch_all(executor)
	.await
}

/// The live domain row an admin action changes, locked for the
/// transaction (so the read state and the audit row describe the change).
#[derive(Debug, Clone, FromRow)]
pub struct LockedDomain {
	pub domain: String,
	pub status: String,
	pub organization_id: String,
	pub sending_blocked_message: Option<String>,
	pub daily_cap_override: Option<i32>,
}

pub async fn lock_live_domain(
	conn: &mut PgConnection,
	domain_id: &str,
) -> sqlx::Result<Option<LockedDomain>> {
	sqlx::query_as(
		r#"SELECT domain, status::text AS status, organization_id,
			sending_blocked_message, daily_cap_override
		FROM domain WHERE id = $1 AND deleted_at IS NULL
		FOR UPDATE"#,
	)
	.bind(domain_id)
	.fetch_optional(conn)
	.await
}

pub async fn set_status(
	conn: &mut PgConnection,
	domain_id: &str,
	status: DomainStatus,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query("UPDATE domain SET status = $2::domain_status, updated_at = $3 WHERE id = $1")
		.bind(domain_id)
		.bind(status.as_str())
		.bind(now)
		.execute(conn)
		.await?;
	Ok(())
}

/// Sets (`Some(message)`) or lifts (`None`) the admin sending block.
pub async fn set_sending_block(
	conn: &mut PgConnection,
	domain_id: &str,
	message: Option<&str>,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE domain SET
			sending_blocked_at = CASE WHEN $2::text IS NULL THEN NULL ELSE $3 END,
			sending_blocked_message = $2,
			sending_blocked_source = CASE WHEN $2::text IS NULL THEN NULL ELSE 'admin' END,
			updated_at = $3
		WHERE id = $1"#,
	)
	.bind(domain_id)
	.bind(message)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

pub async fn set_cap_override(
	conn: &mut PgConnection,
	domain_id: &str,
	cap: Option<i32>,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query("UPDATE domain SET daily_cap_override = $2, updated_at = $3 WHERE id = $1")
		.bind(domain_id)
		.bind(cap)
		.bind(now)
		.execute(conn)
		.await?;
	Ok(())
}

/// Marks the domain and its live DNS records as verifying, for the worker
/// to re-check.
pub async fn mark_verifying(
	conn: &mut PgConnection,
	domain_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE domain SET status = 'verifying', user_verified_domain = true, updated_at = $2
		WHERE id = $1"#,
	)
	.bind(domain_id)
	.bind(now)
	.execute(&mut *conn)
	.await?;
	sqlx::query(
		r#"UPDATE domain_dns_record SET status = 'verifying', verification_error = NULL
		WHERE domain_id = $1 AND deleted_at IS NULL"#,
	)
	.bind(domain_id)
	.execute(conn)
	.await?;
	Ok(())
}
