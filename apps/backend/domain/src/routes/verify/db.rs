//! SQL for verification (group `verify`): steps 2 and 3 and the fast path.
//! Every UPDATE sets `updated_at` (drizzle `$onUpdate`). Step 1 is
//! `shared::rows::find_domain_with_records`.

use chrono::NaiveDateTime;
use sqlx::PgPool;

use crate::shared::rows::now;

/// Step 2: `{ status: "verifying", userVerifiedDomain: true }`.
pub async fn set_domain_verifying(db: &PgPool, domain_id: &str) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain SET status = 'verifying'::domain_status, user_verified_domain = true, \
		 updated_at = $2 WHERE id = $1",
	)
	.bind(domain_id)
	.bind(now())
	.execute(db)
	.await?;
	Ok(())
}

/// Step 2: the records that are checked go to `verifying`.
pub async fn set_records_verifying(
	db: &PgPool,
	domain_id: &str,
	ids: &[String],
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain_dns_record SET status = 'verifying'::domain_status, updated_at = $3 \
		 WHERE domain_id = $1 AND id = ANY($2)",
	)
	.bind(domain_id)
	.bind(ids)
	.bind(now())
	.execute(db)
	.await?;
	Ok(())
}

/// Step 2: the records that are not checked go back to `pending`, without
/// an error.
pub async fn set_records_pending(db: &PgPool, domain_id: &str, ids: &[String]) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain_dns_record SET status = 'pending'::domain_status, verification_error = NULL, \
		 updated_at = $3 WHERE domain_id = $1 AND id = ANY($2)",
	)
	.bind(domain_id)
	.bind(ids)
	.bind(now())
	.execute(db)
	.await?;
	Ok(())
}

/// Step 3 rollback: the domain's previous status and `userVerifiedDomain`.
pub async fn restore_domain_status(
	db: &PgPool,
	domain_id: &str,
	status: &str,
	user_verified_domain: bool,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain SET status = $2::domain_status, user_verified_domain = $3, updated_at = $4 \
		 WHERE id = $1",
	)
	.bind(domain_id)
	.bind(status)
	.bind(user_verified_domain)
	.bind(now())
	.execute(db)
	.await?;
	Ok(())
}

/// Step 3 rollback: one record's previous status.
pub async fn restore_record_status(db: &PgPool, record_id: &str, status: &str) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain_dns_record SET status = $2::domain_status, updated_at = $3 WHERE id = $1",
	)
	.bind(record_id)
	.bind(status)
	.bind(now())
	.execute(db)
	.await?;
	Ok(())
}

/// Fast path: the domain is verified.
pub async fn mark_domain_active(
	db: &PgPool,
	domain_id: &str,
	is_tracking_domain: bool,
	at: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain SET status = 'active'::domain_status, system_verified = true, \
		 user_verified_domain = true, last_verified_at = $3, verification_failed_reason = NULL, \
		 is_tracking_domain = $2, updated_at = $3 WHERE id = $1",
	)
	.bind(domain_id)
	.bind(is_tracking_domain)
	.bind(at)
	.execute(db)
	.await?;
	Ok(())
}

/// Fast path: one checked record is active.
pub async fn mark_record_active(db: &PgPool, record_id: &str) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain_dns_record SET status = 'active'::domain_status, verification_error = NULL, \
		 updated_at = $2 WHERE id = $1",
	)
	.bind(record_id)
	.bind(now())
	.execute(db)
	.await?;
	Ok(())
}
