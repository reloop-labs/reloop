//! Queries behind the credits routes (usage, org plans, transactions,
//! top-up) and the `email.sent` / `inbox.inbound_received` subscribers.
//!
//! Balance changes are single `UPDATE ... RETURNING` statements on a row the
//! caller has locked (`org_billing::lock_org_billing`), so the value written
//! to the ledger is the one that was stored, never a stale read.

use chrono::NaiveDateTime;
use reloop_service::billing::now_millis;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

use crate::models::credits::{LedgerRow, PlanConversion, UsageCounts};

/// Every count `GET /v1/usage` shows, in one round trip. `period_start`
/// bounds the period totals, `day_start` the daily send total.
pub async fn usage_counts(
	db: &PgPool,
	organization_id: &str,
	period_start: NaiveDateTime,
	day_start: NaiveDateTime,
) -> sqlx::Result<UsageCounts> {
	sqlx::query_as(
		"SELECT \
		 (SELECT COALESCE(SUM(credits_consumed), 0)::bigint FROM email_send \
		  WHERE organization_id = $1 AND sent_at >= $2) AS credits_sent, \
		 (SELECT COUNT(*) FROM inbound_email \
		  WHERE organization_id = $1 AND created_at >= $2 AND status <> 'spam') AS credits_received, \
		 (SELECT COUNT(*) FROM mailbox WHERE organization_id = $1) AS agent_inboxes, \
		 (SELECT COUNT(*) FROM webhook \
		  WHERE organization_id = $1 AND deleted_at IS NULL) AS webhooks, \
		 (SELECT COUNT(*) FROM domain WHERE organization_id = $1 AND deleted_at IS NULL \
		  AND is_sending_email_enabled = true) AS custom_domains, \
		 (SELECT COALESCE(SUM(credits_consumed), 0)::bigint FROM email_send \
		  WHERE organization_id = $1 AND sent_at >= $3) AS daily_sent, \
		 (SELECT COUNT(*) FROM smtp_provider WHERE organization_id = $1) AS smtp_providers, \
		 (SELECT COUNT(*) FROM contact \
		  WHERE organization_id = $1 AND deleted_at IS NULL) AS contacts, \
		 (SELECT COUNT(*) FROM member WHERE organization_id = $1) AS team_members",
	)
	.bind(organization_id)
	.bind(period_start)
	.bind(day_start)
	.fetch_one(db)
	.await
}

/// The latest admin plan conversion (`organization.convert_to_*`). The TS
/// `LIKE` left `_` unescaped (any character); here it is literal.
pub async fn latest_plan_conversion(
	db: &PgPool,
	organization_id: &str,
) -> sqlx::Result<Option<PlanConversion>> {
	sqlx::query_as(
		"SELECT CASE WHEN jsonb_typeof(metadata -> 'toPlan') = 'string' \
		 THEN metadata ->> 'toPlan' END AS to_plan, created_at \
		 FROM admin_audit_log \
		 WHERE organization_id = $1 AND action LIKE 'organization.convert\\_to\\_%' ESCAPE '\\' \
		 ORDER BY created_at DESC LIMIT 1",
	)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Organizations the user is a member of, oldest membership first.
pub async fn member_organization_ids(db: &PgPool, user_id: &str) -> sqlx::Result<Vec<String>> {
	sqlx::query_scalar(
		"SELECT organization_id FROM member WHERE user_id = $1 ORDER BY created_at, organization_id",
	)
	.bind(user_id)
	.fetch_all(db)
	.await
}

/// `(organization_id, plan_id)` for the organizations that have a plan row.
pub async fn plan_ids_for(
	db: &PgPool,
	organization_ids: &[String],
) -> sqlx::Result<Vec<(String, String)>> {
	sqlx::query_as(
		"SELECT organization_id, plan_id::text FROM organization_plan \
		 WHERE organization_id = ANY($1)",
	)
	.bind(organization_ids)
	.fetch_all(db)
	.await
}

/// The 50 latest ledger entries of an organization.
pub async fn list_ledger(db: &PgPool, organization_id: &str) -> sqlx::Result<Vec<LedgerRow>> {
	sqlx::query_as(
		"SELECT id, organization_id, organization_credits_id, entry_type::text AS entry_type, \
		 delta, balance_after, reason, created_at FROM credit_ledger \
		 WHERE organization_id = $1 ORDER BY created_at DESC, id DESC LIMIT 50",
	)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// Adds `amount` to the monthly balance; returns the stored balance.
pub async fn add_credits_remaining(
	conn: &mut PgConnection,
	credits_id: &str,
	amount: i32,
) -> sqlx::Result<i32> {
	sqlx::query_scalar(
		"UPDATE organization_credits SET credits_remaining = credits_remaining + $2, \
		 updated_at = $3 WHERE id = $1 RETURNING credits_remaining",
	)
	.bind(credits_id)
	.bind(amount)
	.bind(now_millis())
	.fetch_one(conn)
	.await
}

/// One `admin_audit_log` row (`aal_<cuid2>`).
pub async fn insert_admin_audit(
	conn: &mut PgConnection,
	actor_user_id: &str,
	action: &str,
	organization_id: &str,
	metadata: &Value,
) -> sqlx::Result<()> {
	sqlx::query(
		"INSERT INTO admin_audit_log (id, actor_user_id, action, resource_type, resource_id, \
		 organization_id, metadata, created_at) \
		 VALUES ($1, $2, $3, 'organization', $4, $4, $5, $6)",
	)
	.bind(format!("aal_{}", cuid2::create_id()))
	.bind(actor_user_id)
	.bind(action)
	.bind(organization_id)
	.bind(sqlx::types::Json(metadata))
	.bind(now_millis())
	.execute(conn)
	.await?;
	Ok(())
}

/// The organization an `email_log` row belongs to.
pub async fn email_log_organization(
	conn: &mut PgConnection,
	email_log_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar("SELECT organization_id FROM email_log WHERE id = $1")
		.bind(email_log_id)
		.fetch_optional(conn)
		.await
}

pub async fn email_send_exists(conn: &mut PgConnection, email_log_id: &str) -> sqlx::Result<bool> {
	sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM email_send WHERE email_log_id = $1)")
		.bind(email_log_id)
		.fetch_one(conn)
		.await
}

/// The billing-audit `email_send` row of a sent batch; returns its id.
pub async fn insert_email_send(
	conn: &mut PgConnection,
	organization_id: &str,
	credits_id: &str,
	email_log_id: Option<&str>,
	credits_consumed: i32,
	now: NaiveDateTime,
) -> sqlx::Result<String> {
	let id = format!("esn_{}", cuid2::create_id());
	sqlx::query(
		"INSERT INTO email_send (id, organization_id, organization_credits_id, email_log_id, \
		 recipient_email, counted_in_credits, credits_consumed, status, sent_at, created_at) \
		 VALUES ($1, $2, $3, $4, 'multiple@recipients.info', true, $5, 'sent'::email_send_status, $6, $6)",
	)
	.bind(&id)
	.bind(organization_id)
	.bind(credits_id)
	.bind(email_log_id)
	.bind(credits_consumed)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(id)
}

/// Charges `n` sent credits; returns the stored `(credits_used,
/// credits_remaining)`. The balance floors at zero.
pub async fn charge_sent_credits(
	conn: &mut PgConnection,
	credits_id: &str,
	n: i32,
	now: NaiveDateTime,
) -> sqlx::Result<(i32, i32)> {
	sqlx::query_as(
		"UPDATE organization_credits SET credits_used = credits_used + $2, \
		 credits_remaining = GREATEST(0, credits_remaining - $2), updated_at = $3 \
		 WHERE id = $1 RETURNING credits_used, credits_remaining",
	)
	.bind(credits_id)
	.bind(n)
	.bind(now)
	.fetch_one(conn)
	.await
}

/// Number of `email_send` rows (batches) since `since`, for `usage.updated`.
pub async fn email_sends_since(
	db: &PgPool,
	organization_id: &str,
	since: NaiveDateTime,
) -> sqlx::Result<i64> {
	sqlx::query_scalar(
		"SELECT COUNT(*) FROM email_send WHERE organization_id = $1 AND sent_at >= $2",
	)
	.bind(organization_id)
	.bind(since)
	.fetch_one(db)
	.await
}

/// `(organization_id, status)` of an inbound email.
pub async fn inbound_email_owner(
	conn: &mut PgConnection,
	inbound_email_id: &str,
) -> sqlx::Result<Option<(String, String)>> {
	sqlx::query_as("SELECT organization_id, status::text FROM inbound_email WHERE id = $1")
		.bind(inbound_email_id)
		.fetch_optional(conn)
		.await
}

/// Whether this inbound email was already charged.
pub async fn receive_charge_exists(
	conn: &mut PgConnection,
	organization_id: &str,
	inbound_email_id: &str,
) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM credit_ledger WHERE organization_id = $1 \
		 AND entry_type = 'email_received' AND reference_id = $2)",
	)
	.bind(organization_id)
	.bind(inbound_email_id)
	.fetch_one(conn)
	.await
}

/// Stores the counters a receive charge computed on the locked row.
pub async fn store_receive_charge(
	conn: &mut PgConnection,
	credits_id: &str,
	credits_used: i32,
	credits_remaining: i32,
	from_prepaid: i32,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE organization_credits SET credits_used = $2, credits_remaining = $3, \
		 prepaid_credits = prepaid_credits - $4, updated_at = $5 WHERE id = $1",
	)
	.bind(credits_id)
	.bind(credits_used)
	.bind(credits_remaining)
	.bind(from_prepaid)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}
