//! Every SQL query the startup program routes run.

use chrono::NaiveDateTime;
use sqlx::{PgConnection, PgPool};

use super::models::{CreateResponse, NewApplication, StartupApplication};

const COLUMNS: &str = "id, email, full_name, company, website, role, monthly_volume, use_case, \
	status::text AS status, reviewed_at, review_note, created_at, updated_at";

pub async fn insert(
	db: &mut PgConnection,
	id: &str,
	app: &NewApplication,
	now: NaiveDateTime,
) -> sqlx::Result<CreateResponse> {
	sqlx::query_as(
		r#"INSERT INTO startup_application
			(id, email, full_name, company, website, role, monthly_volume, use_case, created_at, updated_at)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)
		RETURNING id, status::text AS status, created_at"#,
	)
	.bind(id)
	.bind(&app.email)
	.bind(&app.full_name)
	.bind(&app.company)
	.bind(&app.website)
	.bind(&app.role)
	.bind(&app.monthly_volume)
	.bind(&app.use_case)
	.bind(now)
	.fetch_one(db)
	.await
}

/// Serializes submissions from one email (stored lowercased) until the
/// transaction ends, so two concurrent forms cannot both pass the pending
/// check.
pub async fn lock_email(db: &mut PgConnection, email: &str) -> sqlx::Result<()> {
	sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('startup_application:' || $1, 0))")
		.bind(email)
		.execute(db)
		.await
		.map(|_| ())
}

/// Whether an application from `email` (stored lowercased) is pending.
pub async fn pending_exists(db: &mut PgConnection, email: &str) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM startup_application \
		 WHERE lower(email) = $1 AND status = 'pending')",
	)
	.bind(email)
	.fetch_one(db)
	.await
}

/// Newest first, `id` breaking ties so pages never repeat or skip a row.
fn list_sql() -> String {
	format!(
		r#"SELECT {COLUMNS} FROM startup_application
		WHERE ($1::text IS NULL OR status::text = $1)
		  AND ($2::text IS NULL OR email ILIKE $2 ESCAPE '\' OR company ILIKE $2 ESCAPE '\'
		       OR full_name ILIKE $2 ESCAPE '\')
		ORDER BY created_at DESC, id DESC
		LIMIT $3 OFFSET $4"#
	)
}

/// `status` (a known status or none) and `pattern` (escaped `%q%` or none)
/// both apply when given.
pub async fn list(
	db: &PgPool,
	status: Option<&str>,
	pattern: Option<&str>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<StartupApplication>> {
	sqlx::query_as(&list_sql())
		.bind(status)
		.bind(pattern)
		.bind(limit)
		.bind(offset)
		.fetch_all(db)
		.await
}

pub async fn count(db: &PgPool, status: Option<&str>, pattern: Option<&str>) -> sqlx::Result<i64> {
	sqlx::query_scalar(
		r#"SELECT count(*) FROM startup_application
		WHERE ($1::text IS NULL OR status::text = $1)
		  AND ($2::text IS NULL OR email ILIKE $2 ESCAPE '\' OR company ILIKE $2 ESCAPE '\'
		       OR full_name ILIKE $2 ESCAPE '\')"#,
	)
	.bind(status)
	.bind(pattern)
	.fetch_one(db)
	.await
}

pub async fn find(db: &PgPool, id: &str) -> sqlx::Result<Option<StartupApplication>> {
	sqlx::query_as(&format!(
		"SELECT {COLUMNS} FROM startup_application WHERE id = $1"
	))
	.bind(id)
	.fetch_optional(db)
	.await
}

/// The current status, row-locked until the transaction ends, so two
/// concurrent reviews cannot both see the same previous status.
pub async fn lock_status(conn: &mut PgConnection, id: &str) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar("SELECT status::text FROM startup_application WHERE id = $1 FOR UPDATE")
		.bind(id)
		.fetch_optional(conn)
		.await
}

pub async fn review(
	conn: &mut PgConnection,
	id: &str,
	status: &str,
	review_note: Option<&str>,
	now: NaiveDateTime,
) -> sqlx::Result<Option<StartupApplication>> {
	sqlx::query_as(&format!(
		r#"UPDATE startup_application
		SET status = $2::startup_application_status, review_note = $3,
			reviewed_at = $4, updated_at = $4
		WHERE id = $1
		RETURNING {COLUMNS}"#
	))
	.bind(id)
	.bind(status)
	.bind(review_note)
	.bind(now)
	.fetch_optional(conn)
	.await
}

#[cfg(test)]
mod tests {
	#[test]
	fn list_breaks_created_at_ties_by_id() {
		assert!(super::list_sql().contains("ORDER BY created_at DESC, id DESC"));
	}
}
