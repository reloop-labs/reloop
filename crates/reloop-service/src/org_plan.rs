//! An organization's billing rows and the plan changes shared by billing
//! (Polar webhooks, credits) and the admin console, a port of
//! `@reloop/db/org-plan-change` and `@reloop/db/inbox-plan-cap`. A downgrade
//! from either side closes the period, resets credits and pauses over-cap
//! inboxes the same way.
//!
//! Every function takes a `&mut PgConnection` so callers decide the
//! transaction: pass `&mut *tx`. Plan, subscription status and ledger entry
//! types are Postgres enums: rows read them through `::text` (the
//! `*_COLUMNS` constants) and writes cast with `$n::plan_id` etc.

use anyhow::Context;
use chrono::NaiveDateTime;
use sqlx::{FromRow, PgConnection, Row, postgres::PgRow};

use crate::{
	billing::{self, close_period_snapshot, has_active_prepaid, next_month},
	pricing::{PlanId, PlanLimits, apply_plan_change},
};

/// `organization_plan` columns, in [`OrgPlanRow`] order.
pub const PLAN_COLUMNS: &str = "id, organization_id, plan_id::text AS plan_id, monthly_emails, \
	daily_email_limit, overage_enabled, max_agent_inboxes, max_webhooks, max_custom_domains, \
	max_attachment_bytes, data_retention_days, dedicated_ip_count, max_smtp_providers, \
	created_at, updated_at";

/// `organization_credits` columns, in [`OrgCreditsRow`] order.
pub const CREDITS_COLUMNS: &str = "id, organization_id, credits_used, credits_remaining, \
	monthly_credits, daily_emails_used, prepaid_credits, prepaid_expires_at, daily_window_start, \
	current_period_start, current_period_end, status, created_at, updated_at";

/// `organization_subscription` columns, in [`OrgSubscriptionRow`] order.
pub const SUBSCRIPTION_COLUMNS: &str = "id, organization_id, plan_id::text AS plan_id, \
	status::text AS status, polar_subscription_id, polar_customer_id, \
	billing_cycle::text AS billing_cycle, current_period_start, current_period_end, \
	cancel_at_period_end, canceled_at, past_due_since, created_at, updated_at";

fn plan_id_column(row: &PgRow, column: &str) -> sqlx::Result<PlanId> {
	let raw: String = row.try_get(column)?;
	PlanId::parse(&raw).ok_or_else(|| sqlx::Error::ColumnDecode {
		index: column.to_string(),
		source: format!("unknown plan_id {raw:?}").into(),
	})
}

/// An `organization_plan` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgPlanRow {
	pub id: String,
	pub organization_id: String,
	pub plan_id: PlanId,
	pub monthly_emails: i32,
	/// `None`: no daily cap.
	pub daily_email_limit: Option<i32>,
	pub overage_enabled: bool,
	pub max_agent_inboxes: i32,
	pub max_webhooks: i32,
	pub max_custom_domains: i32,
	pub max_attachment_bytes: i32,
	pub data_retention_days: i32,
	pub dedicated_ip_count: i32,
	pub max_smtp_providers: i32,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

impl<'r> FromRow<'r, PgRow> for OrgPlanRow {
	fn from_row(row: &'r PgRow) -> sqlx::Result<Self> {
		Ok(Self {
			id: row.try_get("id")?,
			organization_id: row.try_get("organization_id")?,
			plan_id: plan_id_column(row, "plan_id")?,
			monthly_emails: row.try_get("monthly_emails")?,
			daily_email_limit: row.try_get("daily_email_limit")?,
			overage_enabled: row.try_get("overage_enabled")?,
			max_agent_inboxes: row.try_get("max_agent_inboxes")?,
			max_webhooks: row.try_get("max_webhooks")?,
			max_custom_domains: row.try_get("max_custom_domains")?,
			max_attachment_bytes: row.try_get("max_attachment_bytes")?,
			data_retention_days: row.try_get("data_retention_days")?,
			dedicated_ip_count: row.try_get("dedicated_ip_count")?,
			max_smtp_providers: row.try_get("max_smtp_providers")?,
			created_at: row.try_get("created_at")?,
			updated_at: row.try_get("updated_at")?,
		})
	}
}

/// An `organization_credits` row.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct OrgCreditsRow {
	pub id: String,
	pub organization_id: String,
	pub credits_used: i32,
	pub credits_remaining: i32,
	pub monthly_credits: i32,
	pub daily_emails_used: i32,
	/// Pay-as-you-go balance, spent after the monthly pool runs out.
	pub prepaid_credits: i32,
	/// The prepaid balance is void after this.
	pub prepaid_expires_at: Option<NaiveDateTime>,
	pub daily_window_start: NaiveDateTime,
	pub current_period_start: NaiveDateTime,
	pub current_period_end: NaiveDateTime,
	pub status: String,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

impl OrgCreditsRow {
	/// `usablePrepaidCredits(row, now)`.
	pub fn usable_prepaid(&self, now: NaiveDateTime) -> i32 {
		billing::usable_prepaid_credits(self.prepaid_credits, self.prepaid_expires_at, now)
	}
}

/// An `organization_subscription` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgSubscriptionRow {
	pub id: String,
	pub organization_id: String,
	pub plan_id: PlanId,
	/// `subscription_status`: active, past_due, cancelled, trialing, paused.
	pub status: String,
	pub polar_subscription_id: Option<String>,
	pub polar_customer_id: Option<String>,
	/// `billing_cycle`: monthly or annual.
	pub billing_cycle: String,
	pub current_period_start: NaiveDateTime,
	pub current_period_end: NaiveDateTime,
	pub cancel_at_period_end: bool,
	pub canceled_at: Option<NaiveDateTime>,
	pub past_due_since: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

impl<'r> FromRow<'r, PgRow> for OrgSubscriptionRow {
	fn from_row(row: &'r PgRow) -> sqlx::Result<Self> {
		Ok(Self {
			id: row.try_get("id")?,
			organization_id: row.try_get("organization_id")?,
			plan_id: plan_id_column(row, "plan_id")?,
			status: row.try_get("status")?,
			polar_subscription_id: row.try_get("polar_subscription_id")?,
			polar_customer_id: row.try_get("polar_customer_id")?,
			billing_cycle: row.try_get("billing_cycle")?,
			current_period_start: row.try_get("current_period_start")?,
			current_period_end: row.try_get("current_period_end")?,
			cancel_at_period_end: row.try_get("cancel_at_period_end")?,
			canceled_at: row.try_get("canceled_at")?,
			past_due_since: row.try_get("past_due_since")?,
			created_at: row.try_get("created_at")?,
			updated_at: row.try_get("updated_at")?,
		})
	}
}

/// `OrgBillingRow`: the three rows billing reads together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgBillingRow {
	pub plan: OrgPlanRow,
	pub subscription: OrgSubscriptionRow,
	pub credits: OrgCreditsRow,
}

/// `ledger_entry_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerEntryType {
	CreditPurchased,
	EmailSent,
	EmailReceived,
	RolloverApplied,
	ManualAdjustment,
	Refund,
	PlanChange,
	PeriodReset,
	CreditExpired,
}

impl LedgerEntryType {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::CreditPurchased => "credit_purchased",
			Self::EmailSent => "email_sent",
			Self::EmailReceived => "email_received",
			Self::RolloverApplied => "rollover_applied",
			Self::ManualAdjustment => "manual_adjustment",
			Self::Refund => "refund",
			Self::PlanChange => "plan_change",
			Self::PeriodReset => "period_reset",
			Self::CreditExpired => "credit_expired",
		}
	}
}

/// One `credit_ledger` row to insert.
#[derive(Debug, Clone)]
pub struct LedgerEntry<'a> {
	pub organization_id: &'a str,
	pub organization_credits_id: &'a str,
	pub entry_type: LedgerEntryType,
	pub delta: i32,
	pub balance_after: i32,
	pub reason: Option<&'a str>,
	/// `email_send.id`, `inbound_email.id`, a Polar order id, ...
	pub reference_id: Option<&'a str>,
}

/// Inserts a ledger row (`cld_<cuid2>`) and returns its id.
pub async fn insert_ledger_entry(
	conn: &mut PgConnection,
	entry: &LedgerEntry<'_>,
) -> sqlx::Result<String> {
	let id = format!("cld_{}", cuid2::create_id());
	sqlx::query(
		"INSERT INTO credit_ledger (id, organization_id, organization_credits_id, entry_type, \
		 delta, balance_after, reason, reference_id, created_at) \
		 VALUES ($1, $2, $3, $4::ledger_entry_type, $5, $6, $7, $8, $9)",
	)
	.bind(&id)
	.bind(entry.organization_id)
	.bind(entry.organization_credits_id)
	.bind(entry.entry_type.as_str())
	.bind(entry.delta)
	.bind(entry.balance_after)
	.bind(entry.reason)
	.bind(entry.reference_id)
	.bind(billing::now_millis())
	.execute(conn)
	.await?;
	Ok(id)
}

/// `limitsFromRow`.
pub fn limits_from_row(row: &OrgPlanRow) -> PlanLimits {
	PlanLimits {
		plan_id: row.plan_id,
		monthly_emails: row.monthly_emails.into(),
		daily_email_limit: row.daily_email_limit.map(i64::from),
		overage_enabled: row.overage_enabled,
		max_agent_inboxes: row.max_agent_inboxes.into(),
		max_webhooks: row.max_webhooks.into(),
		max_custom_domains: row.max_custom_domains.into(),
		max_attachment_bytes: row.max_attachment_bytes.into(),
		data_retention_days: row.data_retention_days.into(),
		dedicated_ip_count: row.dedicated_ip_count.into(),
		max_smtp_providers: row.max_smtp_providers.into(),
	}
}

/// [`PlanLimits`] as the `integer` columns hold them.
struct PlanValues {
	plan_id: PlanId,
	monthly_emails: i32,
	daily_email_limit: Option<i32>,
	overage_enabled: bool,
	max_agent_inboxes: i32,
	max_webhooks: i32,
	max_custom_domains: i32,
	max_attachment_bytes: i32,
	data_retention_days: i32,
	dedicated_ip_count: i32,
	max_smtp_providers: i32,
}

/// Fails instead of wrapping when a limit does not fit the column.
fn plan_values(limits: &PlanLimits) -> anyhow::Result<PlanValues> {
	let int = |name: &str, value: i64| {
		i32::try_from(value)
			.with_context(|| format!("{name} {value} does not fit an integer column"))
	};
	Ok(PlanValues {
		plan_id: limits.plan_id,
		monthly_emails: int("monthlyEmails", limits.monthly_emails)?,
		daily_email_limit: limits
			.daily_email_limit
			.map(|v| int("dailyEmailLimit", v))
			.transpose()?,
		overage_enabled: limits.overage_enabled,
		max_agent_inboxes: int("maxAgentInboxes", limits.max_agent_inboxes)?,
		max_webhooks: int("maxWebhooks", limits.max_webhooks)?,
		max_custom_domains: int("maxCustomDomains", limits.max_custom_domains)?,
		max_attachment_bytes: int("maxAttachmentBytes", limits.max_attachment_bytes)?,
		data_retention_days: int("dataRetentionDays", limits.data_retention_days)?,
		dedicated_ip_count: int("dedicatedIpCount", limits.dedicated_ip_count)?,
		max_smtp_providers: int("maxSmtpProviders", limits.max_smtp_providers)?,
	})
}

/// The organization's plan row, if any.
pub async fn find_org_plan(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<OrgPlanRow>> {
	sqlx::query_as(&format!(
		"SELECT {PLAN_COLUMNS} FROM organization_plan WHERE organization_id = $1"
	))
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

async fn update_plan(
	conn: &mut PgConnection,
	plan_row_id: &str,
	v: &PlanValues,
) -> anyhow::Result<OrgPlanRow> {
	sqlx::query_as(&format!(
		"UPDATE organization_plan SET plan_id = $2::plan_id, monthly_emails = $3, \
		 daily_email_limit = $4, overage_enabled = $5, max_agent_inboxes = $6, max_webhooks = $7, \
		 max_custom_domains = $8, max_attachment_bytes = $9, data_retention_days = $10, \
		 dedicated_ip_count = $11, max_smtp_providers = $12, updated_at = $13 \
		 WHERE id = $1 RETURNING {PLAN_COLUMNS}"
	))
	.bind(plan_row_id)
	.bind(v.plan_id.as_str())
	.bind(v.monthly_emails)
	.bind(v.daily_email_limit)
	.bind(v.overage_enabled)
	.bind(v.max_agent_inboxes)
	.bind(v.max_webhooks)
	.bind(v.max_custom_domains)
	.bind(v.max_attachment_bytes)
	.bind(v.data_retention_days)
	.bind(v.dedicated_ip_count)
	.bind(v.max_smtp_providers)
	.bind(billing::now_millis())
	.fetch_optional(conn)
	.await?
	.context("Failed to update organization plan")
}

/// `applyLimitsToOrgPlan`: writes `limits` to the organization's plan row,
/// creating it when missing. When the inbox cap changes, over-cap inboxes
/// are suspended (or suspended ones re-activated).
///
/// Unlike the TS (which raced into a unique violation), a concurrent create
/// of the same row turns into an update of the winner's row.
pub async fn apply_limits_to_org_plan(
	conn: &mut PgConnection,
	organization_id: &str,
	limits: &PlanLimits,
) -> anyhow::Result<OrgPlanRow> {
	let values = plan_values(limits)?;
	let existing: Option<OrgPlanRow> = sqlx::query_as(&format!(
		"SELECT {PLAN_COLUMNS} FROM organization_plan WHERE organization_id = $1 FOR UPDATE"
	))
	.bind(organization_id)
	.fetch_optional(&mut *conn)
	.await?;

	let existing = match existing {
		Some(row) => row,
		None => {
			let now = billing::now_millis();
			let created: Option<OrgPlanRow> = sqlx::query_as(&format!(
				"INSERT INTO organization_plan (id, organization_id, plan_id, monthly_emails, \
				 daily_email_limit, overage_enabled, max_agent_inboxes, max_webhooks, \
				 max_custom_domains, max_attachment_bytes, data_retention_days, dedicated_ip_count, \
				 max_smtp_providers, created_at, updated_at) \
				 VALUES ($1, $2, $3::plan_id, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $14) \
				 ON CONFLICT (organization_id) DO NOTHING RETURNING {PLAN_COLUMNS}"
			))
			.bind(format!("opl_{}", cuid2::create_id()))
			.bind(organization_id)
			.bind(values.plan_id.as_str())
			.bind(values.monthly_emails)
			.bind(values.daily_email_limit)
			.bind(values.overage_enabled)
			.bind(values.max_agent_inboxes)
			.bind(values.max_webhooks)
			.bind(values.max_custom_domains)
			.bind(values.max_attachment_bytes)
			.bind(values.data_retention_days)
			.bind(values.dedicated_ip_count)
			.bind(values.max_smtp_providers)
			.bind(now)
			.fetch_optional(&mut *conn)
			.await?;
			if let Some(created) = created {
				return Ok(created);
			}
			// Someone created it meanwhile: update theirs.
			sqlx::query_as(&format!(
				"SELECT {PLAN_COLUMNS} FROM organization_plan WHERE organization_id = $1 FOR UPDATE"
			))
			.bind(organization_id)
			.fetch_optional(&mut *conn)
			.await?
			.context("Failed to create organization plan")?
		}
	};

	let updated = update_plan(conn, &existing.id, &values).await?;
	if updated.max_agent_inboxes != existing.max_agent_inboxes {
		sync_inboxes_to_plan_cap(conn, organization_id, updated.max_agent_inboxes).await?;
	}
	Ok(updated)
}

/// `changeOrgPlan`: moves the organization to `next_plan_id`, keeping
/// customized limits (`apply_plan_change`). Returns the saved limits.
pub async fn change_org_plan(
	conn: &mut PgConnection,
	organization_id: &str,
	next_plan_id: PlanId,
) -> anyhow::Result<PlanLimits> {
	let current = find_org_plan(conn, organization_id).await?;
	let next = apply_plan_change(current.as_ref().map(limits_from_row).as_ref(), next_plan_id);
	let saved = apply_limits_to_org_plan(conn, organization_id, &next).await?;
	Ok(limits_from_row(&saved))
}

/// Arguments of [`close_billing_period`].
#[derive(Debug, Clone)]
pub struct ClosePeriod<'a> {
	pub organization_id: &'a str,
	pub period_start: NaiveDateTime,
	pub period_end: NaiveDateTime,
	pub plan_id: PlanId,
	pub included_emails: i32,
	pub emails_used: i32,
	pub polar_order_id: Option<&'a str>,
}

/// `closeBillingPeriod`: records the period's snapshot (`bpe_<cuid2>`); a
/// period already recorded for that start is left as is.
pub async fn close_billing_period(
	conn: &mut PgConnection,
	period: &ClosePeriod<'_>,
) -> sqlx::Result<()> {
	let snapshot = close_period_snapshot(period.included_emails, period.emails_used);
	sqlx::query(
		"INSERT INTO billing_period (id, organization_id, plan_id, period_start, period_end, \
		 included_emails, emails_used, emails_overage, polar_order_id, created_at) \
		 VALUES ($1, $2, $3::plan_id, $4, $5, $6, $7, $8, $9, $10) ON CONFLICT DO NOTHING",
	)
	.bind(format!("bpe_{}", cuid2::create_id()))
	.bind(period.organization_id)
	.bind(period.plan_id.as_str())
	.bind(period.period_start)
	.bind(period.period_end)
	.bind(snapshot.included_emails)
	.bind(snapshot.emails_used)
	.bind(snapshot.emails_overage)
	.bind(period.polar_order_id)
	.bind(billing::now_millis())
	.execute(conn)
	.await?;
	Ok(())
}

/// `refillCreditsFromPlan`: starts a fresh period with the plan's monthly
/// emails (unused ones do not roll over) and records a `period_reset`.
pub async fn refill_credits_from_plan(
	conn: &mut PgConnection,
	credits_id: &str,
	organization_id: &str,
	monthly_emails: i32,
	period_start: NaiveDateTime,
	period_end: NaiveDateTime,
) -> anyhow::Result<OrgCreditsRow> {
	let updated: OrgCreditsRow = sqlx::query_as(&format!(
		"UPDATE organization_credits SET credits_used = 0, credits_remaining = $2, \
		 monthly_credits = $2, current_period_start = $3, current_period_end = $4, updated_at = $5 \
		 WHERE id = $1 RETURNING {CREDITS_COLUMNS}"
	))
	.bind(credits_id)
	.bind(monthly_emails)
	.bind(period_start)
	.bind(period_end)
	.bind(billing::now_millis())
	.fetch_optional(&mut *conn)
	.await?
	.context("Failed to refill organization credits")?;

	insert_ledger_entry(
		conn,
		&LedgerEntry {
			organization_id,
			organization_credits_id: credits_id,
			entry_type: LedgerEntryType::PeriodReset,
			delta: monthly_emails,
			balance_after: monthly_emails,
			reason: Some("Monthly credit reset (unused emails do not roll over)"),
			reference_id: None,
		},
	)
	.await?;
	Ok(updated)
}

/// Result of [`downgrade_org_to_free`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Downgrade {
	pub downgraded: bool,
	pub plan_id: PlanId,
	pub period_start: NaiveDateTime,
	pub period_end: NaiveDateTime,
}

/// `downgradeOrgToFree`: the subscription ended. Records the paid period,
/// moves the org to Free (Pay as you go while it holds unexpired prepaid
/// credits) and starts a fresh period. No-op when already there.
pub async fn downgrade_org_to_free(
	conn: &mut PgConnection,
	billing_rows: &OrgBillingRow,
	now: NaiveDateTime,
) -> anyhow::Result<Downgrade> {
	let credits = &billing_rows.credits;
	let organization_id = billing_rows.plan.organization_id.as_str();
	let fallback = if has_active_prepaid(credits.prepaid_expires_at, now) {
		PlanId::Payg
	} else {
		PlanId::Free
	};
	if billing_rows.plan.plan_id == fallback {
		return Ok(Downgrade {
			downgraded: false,
			plan_id: fallback,
			period_start: credits.current_period_start,
			period_end: credits.current_period_end,
		});
	}

	close_billing_period(
		conn,
		&ClosePeriod {
			organization_id,
			period_start: credits.current_period_start,
			period_end: now.min(credits.current_period_end),
			plan_id: billing_rows.plan.plan_id,
			included_emails: credits.monthly_credits,
			emails_used: credits.credits_used,
			polar_order_id: None,
		},
	)
	.await?;

	let free = change_org_plan(conn, organization_id, fallback).await?;
	let period_start = now;
	let period_end = next_month(now);
	let monthly = i32::try_from(free.monthly_emails).context("monthly emails out of range")?;
	refill_credits_from_plan(
		conn,
		&credits.id,
		organization_id,
		monthly,
		period_start,
		period_end,
	)
	.await?;
	Ok(Downgrade {
		downgraded: true,
		plan_id: fallback,
		period_start,
		period_end,
	})
}

/// Which mailboxes change when the inbox cap is `cap`: among non-disabled
/// mailboxes (oldest first), the first `cap` keep working, active ones past
/// it are suspended and suspended ones within it re-activated. Returns
/// `(to_reactivate, to_suspend)`.
pub fn plan_inbox_cap(mailboxes: &[(String, String)], cap: i32) -> (Vec<String>, Vec<String>) {
	let cap = usize::try_from(cap.max(0)).unwrap_or(0);
	let eligible = mailboxes.iter().filter(|(_, status)| status != "disabled");
	let mut reactivate = Vec::new();
	let mut suspend = Vec::new();
	for (index, (id, status)) in eligible.enumerate() {
		if index < cap && status == "suspended" {
			reactivate.push(id.clone());
		} else if index >= cap && status == "active" {
			suspend.push(id.clone());
		}
	}
	(reactivate, suspend)
}

/// `syncInboxesToPlanCap`: brings agent inboxes in line with the plan's cap
/// ([`plan_inbox_cap`]); self-hosted has no cap and re-activates all.
/// Returns `(suspended, reactivated)`.
pub async fn sync_inboxes_to_plan_cap(
	conn: &mut PgConnection,
	organization_id: &str,
	max_agent_inboxes: i32,
) -> sqlx::Result<(u64, u64)> {
	if billing::is_self_hosted() {
		let done = sqlx::query(
			"UPDATE mailbox SET status = 'active' WHERE organization_id = $1 AND status = 'suspended'",
		)
		.bind(organization_id)
		.execute(conn)
		.await?;
		return Ok((0, done.rows_affected()));
	}

	// Same lock as inbox creation, so a concurrent create can't slip past.
	sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1::text))")
		.bind(format!("{organization_id}:inbox"))
		.execute(&mut *conn)
		.await?;
	let rows: Vec<(String, String)> = sqlx::query_as(
		"SELECT id, status::text FROM mailbox WHERE organization_id = $1 ORDER BY created_at, id",
	)
	.bind(organization_id)
	.fetch_all(&mut *conn)
	.await?;
	let (reactivate, suspend) = plan_inbox_cap(&rows, max_agent_inboxes);
	if !reactivate.is_empty() {
		sqlx::query("UPDATE mailbox SET status = 'active' WHERE id = ANY($1)")
			.bind(&reactivate)
			.execute(&mut *conn)
			.await?;
	}
	if !suspend.is_empty() {
		sqlx::query("UPDATE mailbox SET status = 'suspended' WHERE id = ANY($1)")
			.bind(&suspend)
			.execute(&mut *conn)
			.await?;
	}
	Ok((suspend.len() as u64, reactivate.len() as u64))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::pricing::get_plan_limits;

	fn boxes(rows: &[(&str, &str)]) -> Vec<(String, String)> {
		rows.iter()
			.map(|(id, status)| (id.to_string(), status.to_string()))
			.collect()
	}

	#[test]
	fn inbox_cap_keeps_the_oldest_and_skips_disabled() {
		let rows = boxes(&[
			("a", "active"),
			("b", "disabled"),
			("c", "suspended"),
			("d", "active"),
			("e", "suspended"),
		]);
		let (reactivate, suspend) = plan_inbox_cap(&rows, 2);
		assert_eq!(reactivate, vec!["c"]);
		assert_eq!(suspend, vec!["d"]);
		let (reactivate, suspend) = plan_inbox_cap(&rows, 0);
		assert!(reactivate.is_empty());
		assert_eq!(suspend, vec!["a", "d"]);
		let (reactivate, suspend) = plan_inbox_cap(&rows, -5);
		assert!(reactivate.is_empty());
		assert_eq!(suspend, vec!["a", "d"]);
		let (reactivate, suspend) = plan_inbox_cap(&rows, 10);
		assert_eq!(reactivate, vec!["c", "e"]);
		assert!(suspend.is_empty());
	}

	#[test]
	fn limits_that_do_not_fit_the_columns_are_refused() {
		let mut limits = get_plan_limits(PlanId::Startup);
		assert!(plan_values(&limits).is_ok());
		limits.monthly_emails = i64::from(i32::MAX) + 1;
		assert!(plan_values(&limits).is_err());
		limits.monthly_emails = 1;
		limits.daily_email_limit = Some(-(1 << 40));
		assert!(plan_values(&limits).is_err());
	}

	#[test]
	fn ledger_entry_types_match_the_enum() {
		assert_eq!(
			LedgerEntryType::CreditPurchased.as_str(),
			"credit_purchased"
		);
		assert_eq!(LedgerEntryType::PeriodReset.as_str(), "period_reset");
		assert_eq!(LedgerEntryType::CreditExpired.as_str(), "credit_expired");
	}

	/// Plan writes, period close and refill against the local Postgres, in
	/// a transaction that is rolled back.
	#[tokio::test]
	async fn plan_changes_round_trip_in_postgres() {
		let url = crate::config::env_or(
			"PG_URL",
			"postgresql://reloop:reloop123@localhost:5432/reloop",
		);
		let Ok(db) = crate::db::connect_lazy(&url) else {
			return;
		};
		if crate::db::ping(&db).await.is_err() {
			eprintln!("skipping: local Postgres not reachable");
			return;
		}
		let mut tx = db.begin().await.unwrap();
		let org = format!("org_test_{}", cuid2::create_id());
		let now = billing::now_millis();
		sqlx::query(
			"INSERT INTO organization (id, name, slug, created_at, updated_at) VALUES ($1, $1, $1, $2, $2)",
		)
		.bind(&org)
		.bind(now)
		.execute(&mut *tx)
		.await
		.unwrap();

		let plan = apply_limits_to_org_plan(&mut tx, &org, &get_plan_limits(PlanId::Free))
			.await
			.unwrap();
		assert_eq!(plan.plan_id, PlanId::Free);
		assert_eq!(plan.daily_email_limit, Some(200));

		let saved = change_org_plan(&mut tx, &org, PlanId::Startup)
			.await
			.unwrap();
		assert_eq!(saved.plan_id, PlanId::Startup);
		assert_eq!(saved.daily_email_limit, None);
		assert_eq!(saved.monthly_emails, 100_000);

		let credits: OrgCreditsRow = sqlx::query_as(&format!(
			"INSERT INTO organization_credits (id, organization_id, current_period_start, \
			 current_period_end, daily_window_start) VALUES ($1, $2, $3, $4, $3) \
			 RETURNING {CREDITS_COLUMNS}"
		))
		.bind(format!("ocr_{}", cuid2::create_id()))
		.bind(&org)
		.bind(now)
		.bind(next_month(now))
		.fetch_one(&mut *tx)
		.await
		.unwrap();
		let subscription: OrgSubscriptionRow = sqlx::query_as(&format!(
			"INSERT INTO organization_subscription (id, organization_id, plan_id, \
			 current_period_end) VALUES ($1, $2, 'startup', $3) RETURNING {SUBSCRIPTION_COLUMNS}"
		))
		.bind(format!("osb_{}", cuid2::create_id()))
		.bind(&org)
		.bind(next_month(now))
		.fetch_one(&mut *tx)
		.await
		.unwrap();
		assert_eq!(subscription.plan_id, PlanId::Startup);
		assert_eq!(subscription.status, "active");

		let rows = OrgBillingRow {
			plan: find_org_plan(&mut tx, &org).await.unwrap().unwrap(),
			subscription,
			credits,
		};
		let outcome = downgrade_org_to_free(&mut tx, &rows, now).await.unwrap();
		assert!(outcome.downgraded);
		assert_eq!(outcome.plan_id, PlanId::Free);
		let periods: i64 =
			sqlx::query_scalar("SELECT count(*) FROM billing_period WHERE organization_id = $1")
				.bind(&org)
				.fetch_one(&mut *tx)
				.await
				.unwrap();
		assert_eq!(periods, 1);
		let resets: i64 = sqlx::query_scalar(
			"SELECT count(*) FROM credit_ledger WHERE organization_id = $1 AND entry_type = 'period_reset'",
		)
		.bind(&org)
		.fetch_one(&mut *tx)
		.await
		.unwrap();
		assert_eq!(resets, 1);
		tx.rollback().await.unwrap();
	}
}
