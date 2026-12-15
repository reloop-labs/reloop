//! Queries behind the billing routes (checkout, portal, periods, admin
//! plan patch) and the Polar webhook. Provisioning, credit-pack grants and
//! refunds keep their SQL next to their locking rules in `org_billing.rs`.

use chrono::NaiveDateTime;
use reloop_service::pricing::PlanId;
use sqlx::{FromRow, PgConnection, PgPool};

/// The organization a Polar customer id belongs to: the one that claimed it
/// (`organization.external_customer_id`), else the one whose subscription
/// row carries it.
pub async fn organization_for_polar_customer(
	conn: &mut PgConnection,
	polar_customer_id: &str,
) -> sqlx::Result<Option<String>> {
	let claimed = polar_customer_owner(&mut *conn, polar_customer_id).await?;
	if claimed.is_some() {
		return Ok(claimed);
	}
	sqlx::query_scalar(
		"SELECT organization_id FROM organization_subscription WHERE polar_customer_id = $1 \
		 ORDER BY created_at LIMIT 1",
	)
	.bind(polar_customer_id)
	.fetch_optional(conn)
	.await
}

/// The organization holding `external_customer_id`, if any.
pub async fn polar_customer_owner(
	conn: &mut PgConnection,
	polar_customer_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar("SELECT id FROM organization WHERE external_customer_id = $1 LIMIT 1")
		.bind(polar_customer_id)
		.fetch_optional(conn)
		.await
}

/// What `resolveBillingContact` reads: the organization and its owner.
#[derive(Debug, Clone, FromRow)]
pub struct BillingContactRow {
	pub billing_email: Option<String>,
	pub billing_name: Option<String>,
	pub name: String,
	pub owner_email: Option<String>,
	pub owner_name: Option<String>,
}

pub async fn billing_contact(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<BillingContactRow>> {
	sqlx::query_as(
		"SELECT o.billing_email, o.billing_name, o.name, u.email AS owner_email, \
		 u.name AS owner_name \
		 FROM organization o \
		 LEFT JOIN LATERAL (SELECT user_id FROM member WHERE organization_id = o.id \
		   AND role = 'owner' ORDER BY created_at LIMIT 1) m ON true \
		 LEFT JOIN \"user\" u ON u.id = m.user_id \
		 WHERE o.id = $1",
	)
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

/// `UPDATE organization_subscription` from a Polar event. `None` keeps
/// the column (the TS `value ?? existing`), evaluated in SQL against the
/// current row.
#[derive(Debug, Clone)]
pub struct SubscriptionUpdate<'a> {
	pub plan_id: Option<PlanId>,
	pub status: &'a str,
	pub polar_subscription_id: Option<&'a str>,
	pub polar_customer_id: Option<&'a str>,
	pub current_period_start: NaiveDateTime,
	pub current_period_end: NaiveDateTime,
	pub cancel_at_period_end: bool,
	pub canceled_at: Option<NaiveDateTime>,
	pub past_due_since: Option<NaiveDateTime>,
	pub updated_at: NaiveDateTime,
}

pub async fn update_subscription(
	conn: &mut PgConnection,
	subscription_id: &str,
	update: &SubscriptionUpdate<'_>,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE organization_subscription SET \
		 plan_id = COALESCE($2::plan_id, plan_id), \
		 status = $3::subscription_status, \
		 polar_subscription_id = COALESCE($4, polar_subscription_id), \
		 polar_customer_id = COALESCE($5, polar_customer_id), \
		 current_period_start = $6, current_period_end = $7, cancel_at_period_end = $8, \
		 canceled_at = $9, past_due_since = $10, updated_at = $11 \
		 WHERE id = $1",
	)
	.bind(subscription_id)
	.bind(update.plan_id.map(PlanId::as_str))
	.bind(update.status)
	.bind(update.polar_subscription_id)
	.bind(update.polar_customer_id)
	.bind(update.current_period_start)
	.bind(update.current_period_end)
	.bind(update.cancel_at_period_end)
	.bind(update.canceled_at)
	.bind(update.past_due_since)
	.bind(update.updated_at)
	.execute(conn)
	.await?;
	Ok(())
}

/// Ledger reference marking that Polar's first paid event for a period of
/// a subscription was applied. Only that event (the renewal) may lower the
/// plan; later events in the same period cannot, whatever product they
/// show. The local rollover moves the stored period on its own, so the
/// stored dates cannot tell the two apart.
pub fn polar_period_reference(polar_subscription_id: &str, period_start: NaiveDateTime) -> String {
	format!(
		"polar_period:{polar_subscription_id}:{}",
		reloop_service::billing::iso(period_start)
	)
}

/// Mid-period change of the monthly allowance: `monthly_credits` becomes
/// `monthly_emails` and `credits_remaining` moves by `delta` from the
/// locked row's current value (clamped to `0..=i32::MAX`).
///
/// The caller picks `delta`: the allowance difference
/// ([`crate::org_billing::plan_allowance_change`]), so usage carries over. Moving the balance by a delta, instead of
/// recomputing `monthly − credits_used` (the TS), keeps manual top-ups and
/// does not charge prepaid-funded sends (which also count in
/// `credits_used`) a second time.
pub async fn resize_current_period(
	conn: &mut PgConnection,
	credits_id: &str,
	monthly_emails: i32,
	delta: i64,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE organization_credits SET monthly_credits = $2, \
		 credits_remaining = LEAST(2147483647, GREATEST(0, credits_remaining::bigint + $3))::int, \
		 updated_at = $4 WHERE id = $1",
	)
	.bind(credits_id)
	.bind(monthly_emails)
	.bind(delta)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// Ledger reference marking a Polar subscription as ended (`revoked`,
/// `canceled`, `incomplete_expired`). Those states are final in Polar, so a
/// marked subscription is never adopted again, whatever order retried
/// deliveries arrive in.
pub fn ended_subscription_reference(polar_subscription_id: &str) -> String {
	format!("polar_subscription_ended:{polar_subscription_id}")
}

pub async fn subscription_marked_ended(
	conn: &mut PgConnection,
	organization_id: &str,
	polar_subscription_id: &str,
) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM credit_ledger WHERE organization_id = $1 \
		 AND entry_type = 'plan_change' AND reference_id = $2)",
	)
	.bind(organization_id)
	.bind(ended_subscription_reference(polar_subscription_id))
	.fetch_one(conn)
	.await
}

/// Whether a ledger row with this exact reference and type exists.
pub async fn ledger_reference_exists(
	conn: &mut PgConnection,
	organization_id: &str,
	entry_type: &str,
	reference_id: &str,
) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM credit_ledger WHERE organization_id = $1 \
		 AND entry_type = $2::ledger_entry_type AND reference_id = $3)",
	)
	.bind(organization_id)
	.bind(entry_type)
	.bind(reference_id)
	.fetch_one(conn)
	.await
}

/// `reference_id`s of the org's ledger rows of one type starting with
/// `prefix` (matched literally).
pub async fn ledger_references_with_prefix(
	conn: &mut PgConnection,
	organization_id: &str,
	entry_type: &str,
	prefix: &str,
) -> sqlx::Result<Vec<Option<String>>> {
	sqlx::query_scalar(
		"SELECT reference_id FROM credit_ledger WHERE organization_id = $1 \
		 AND entry_type = $2::ledger_entry_type AND reference_id LIKE $3 ESCAPE '\\'",
	)
	.bind(organization_id)
	.bind(entry_type)
	.bind(format!("{}%", crate::org_billing::escape_like(prefix)))
	.fetch_all(conn)
	.await
}

/// `organization.external_customer_id = $2` for the org. Unique: the
/// caller runs it in a savepoint and treats a conflict as "not claimed".
pub async fn claim_polar_customer(
	conn: &mut PgConnection,
	organization_id: &str,
	polar_customer_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query("UPDATE organization SET external_customer_id = $2, updated_at = $3 WHERE id = $1")
		.bind(organization_id)
		.bind(polar_customer_id)
		.bind(now)
		.execute(conn)
		.await?;
	Ok(())
}

pub async fn set_subscription_polar_customer(
	conn: &mut PgConnection,
	organization_id: &str,
	polar_customer_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE organization_subscription SET polar_customer_id = $2, updated_at = $3 \
		 WHERE organization_id = $1",
	)
	.bind(organization_id)
	.bind(polar_customer_id)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// One `billing_period` row for `GET /v1/billing/periods`.
#[derive(Debug, Clone, FromRow)]
pub struct BillingPeriodRow {
	pub id: String,
	pub plan_id: String,
	pub period_start: NaiveDateTime,
	pub period_end: NaiveDateTime,
	pub included_emails: i32,
	pub emails_used: i32,
	pub emails_overage: i32,
}

/// The organization's 24 latest closed periods, newest first.
pub async fn list_billing_periods(
	db: &PgPool,
	organization_id: &str,
) -> sqlx::Result<Vec<BillingPeriodRow>> {
	sqlx::query_as(
		"SELECT id, plan_id::text AS plan_id, period_start, period_end, included_emails, \
		 emails_used, emails_overage FROM billing_period WHERE organization_id = $1 \
		 ORDER BY period_start DESC LIMIT 24",
	)
	.bind(organization_id)
	.fetch_all(db)
	.await
}
