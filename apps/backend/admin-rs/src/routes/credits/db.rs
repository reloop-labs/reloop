//! Every SQL query the credits routes run.

use chrono::NaiveDateTime;
use sqlx::{PgConnection, PgPool};

use super::models::{CreditsRow, LedgerItem};

pub async fn organization_name(db: &PgPool, organization_id: &str) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar("SELECT name FROM organization WHERE id = $1")
		.bind(organization_id)
		.fetch_optional(db)
		.await
}

const CREDITS_COLUMNS: &str = "credits_used, credits_remaining, monthly_credits, status,
	current_period_start, current_period_end";

/// The organization's credits row (any status).
pub async fn credits(db: &PgPool, organization_id: &str) -> sqlx::Result<Option<CreditsRow>> {
	sqlx::query_as(&format!(
		"SELECT {CREDITS_COLUMNS} FROM organization_credits WHERE organization_id = $1 LIMIT 1"
	))
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// The 50 newest ledger entries.
pub async fn ledger(db: &PgPool, organization_id: &str) -> sqlx::Result<Vec<LedgerItem>> {
	sqlx::query_as(
		"SELECT id, entry_type::text AS entry_type, delta, balance_after, reason, created_at
		FROM credit_ledger
		WHERE organization_id = $1
		ORDER BY created_at DESC
		LIMIT 50",
	)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// The id of the organization's `active` credits row.
pub async fn active_credits_id(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"SELECT id FROM organization_credits WHERE organization_id = $1 AND status = 'active' LIMIT 1",
	)
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

/// A Free credits row for a fresh period, unless one already exists;
/// returns its id when this call created it.
pub async fn provision_credits(
	conn: &mut PgConnection,
	organization_id: &str,
	monthly: i64,
	period_start: NaiveDateTime,
	period_end: NaiveDateTime,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"INSERT INTO organization_credits (id, organization_id, credits_used, credits_remaining,
			monthly_credits, current_period_start, current_period_end, status)
		VALUES ($1, $2, 0, $3, $3, $4, $5, 'active')
		ON CONFLICT DO NOTHING
		RETURNING id",
	)
	.bind(format!("ocr_{}", cuid2::create_id()))
	.bind(organization_id)
	.bind(monthly)
	.bind(period_start)
	.bind(period_end)
	.fetch_optional(conn)
	.await
}

/// Adds `amount` and returns the new balance, read from the update itself.
pub async fn add_credits(
	conn: &mut PgConnection,
	credits_id: &str,
	amount: i32,
	now: NaiveDateTime,
) -> sqlx::Result<Option<i32>> {
	sqlx::query_scalar(
		"UPDATE organization_credits SET credits_remaining = credits_remaining + $2, updated_at = $3
		WHERE id = $1
		RETURNING credits_remaining",
	)
	.bind(credits_id)
	.bind(amount)
	.bind(now)
	.fetch_optional(conn)
	.await
}

pub async fn insert_manual_adjustment(
	conn: &mut PgConnection,
	organization_id: &str,
	credits_id: &str,
	amount: i32,
	balance_after: i32,
	reason: &str,
) -> sqlx::Result<()> {
	sqlx::query(
		"INSERT INTO credit_ledger (id, organization_id, organization_credits_id, entry_type, delta,
			balance_after, reason)
		VALUES ($1, $2, $3, 'manual_adjustment', $4, $5, $6)",
	)
	.bind(format!("cld_{}", cuid2::create_id()))
	.bind(organization_id)
	.bind(credits_id)
	.bind(amount)
	.bind(balance_after)
	.bind(reason)
	.execute(conn)
	.await?;
	Ok(())
}
