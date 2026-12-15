//! An organization's billing rows, port of `lib/org-billing.ts` (and
//! `utils/credits.ts`).
//!
//! The provisioning core (`get_or_provision_org_billing`,
//! `lock_org_billing`, prepaid expiry and period rollover) comes first;
//! Polar customers, credit-pack grants and refunds are at the bottom. Plan
//! changes, period close and refills are shared in
//! `reloop_service::org_plan`.
//!
//! Always call these inside a transaction (`let mut tx = db.begin()`, pass
//! `&mut tx`): the rollover and webhook paths lock `organization_credits`
//! with `FOR UPDATE`, the same lock the send path takes. Use
//! [`get_or_provision_org_billing_tx`] when you have only the pool.

use anyhow::Context;
use chrono::NaiveDateTime;
use reloop_service::{
	billing::{
		add_months_utc, advance_period, credit_pack, next_month, now_millis,
		plan_monthly_price_cents, utc_day_start,
	},
	org_plan::{
		CREDITS_COLUMNS, ClosePeriod, LedgerEntry, LedgerEntryType, OrgBillingRow, OrgCreditsRow,
		OrgPlanRow, OrgSubscriptionRow, SUBSCRIPTION_COLUMNS, apply_limits_to_org_plan,
		change_org_plan, close_billing_period, find_org_plan, insert_ledger_entry,
		refill_credits_from_plan,
	},
	pricing::{PlanId, get_plan_limits},
};
use sqlx::{Connection, PgConnection, PgPool};

use crate::{db::billing as db, polar::PolarBilling};

async fn find_active_credits(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<OrgCreditsRow>> {
	sqlx::query_as(&format!(
		"SELECT {CREDITS_COLUMNS} FROM organization_credits \
		 WHERE organization_id = $1 AND status = 'active' LIMIT 1"
	))
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

async fn find_subscription(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<OrgSubscriptionRow>> {
	sqlx::query_as(&format!(
		"SELECT {SUBSCRIPTION_COLUMNS} FROM organization_subscription WHERE organization_id = $1"
	))
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

async fn lock_credits(conn: &mut PgConnection, credits_id: &str) -> anyhow::Result<OrgCreditsRow> {
	sqlx::query_as(&format!(
		"SELECT {CREDITS_COLUMNS} FROM organization_credits WHERE id = $1 FOR UPDATE"
	))
	.bind(credits_id)
	.fetch_optional(conn)
	.await?
	.context("Failed to lock organization credits")
}

async fn set_subscription_plan(
	conn: &mut PgConnection,
	organization_id: &str,
	plan_id: PlanId,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE organization_subscription SET plan_id = $2::plan_id, updated_at = $3 \
		 WHERE organization_id = $1",
	)
	.bind(organization_id)
	.bind(plan_id.as_str())
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// `expirePrepaidCredits`: voids prepaid credits past their expiry and moves
/// a Pay as you go org back to Free. Only the caller that clears
/// `prepaid_expires_at` does the work.
async fn expire_prepaid_credits(
	conn: &mut PgConnection,
	plan: OrgPlanRow,
	credits: OrgCreditsRow,
	now: NaiveDateTime,
) -> anyhow::Result<(OrgPlanRow, OrgCreditsRow)> {
	match credits.prepaid_expires_at {
		Some(expires) if expires <= now => {}
		_ => return Ok((plan, credits)),
	}
	let cleared: Option<OrgCreditsRow> = sqlx::query_as(&format!(
		"UPDATE organization_credits SET prepaid_credits = 0, prepaid_expires_at = NULL, \
		 updated_at = $2 WHERE id = $1 AND prepaid_expires_at <= $2 RETURNING {CREDITS_COLUMNS}"
	))
	.bind(&credits.id)
	.bind(now)
	.fetch_optional(&mut *conn)
	.await?;
	let Some(cleared) = cleared else {
		return Ok((plan, credits));
	};

	if credits.prepaid_credits > 0 {
		let reason = format!(
			"Unused email credits expired after {} months",
			credit_pack::VALIDITY_MONTHS
		);
		insert_ledger_entry(
			conn,
			&LedgerEntry {
				organization_id: &cleared.organization_id,
				organization_credits_id: &cleared.id,
				entry_type: LedgerEntryType::CreditExpired,
				delta: -credits.prepaid_credits,
				balance_after: 0,
				reason: Some(&reason),
				reference_id: None,
			},
		)
		.await?;
	}

	let mut plan = plan;
	if plan.plan_id == PlanId::Payg {
		let organization_id = plan.organization_id.clone();
		change_org_plan(conn, &organization_id, PlanId::Free).await?;
		set_subscription_plan(conn, &organization_id, PlanId::Free, now).await?;
		if let Some(refreshed) = find_org_plan(conn, &organization_id).await? {
			plan = refreshed;
		}
	}
	Ok((plan, cleared))
}

/// The allowance a local rollover refills. A Polar-managed subscription
/// that is not `active` (past due, paused, trialing, cancelled) has not paid
/// for the new period, so it gets no more than the Free allowance; the paid
/// refill comes from the webhook's `active` event for that period. The TS
/// refilled the full paid plan whatever the status (fails open: a renewal
/// that never got paid still gave a month of paid credits).
pub fn rollover_allowance(plan: &OrgPlanRow, subscription: &OrgSubscriptionRow) -> i32 {
	let unpaid = subscription.polar_subscription_id.is_some() && subscription.status != "active";
	if !unpaid {
		return plan.monthly_emails;
	}
	let free = i32::try_from(get_plan_limits(PlanId::Free).monthly_emails).unwrap_or(0);
	plan.monthly_emails.min(free)
}

/// The change to this period's `credits_remaining` when a paid plan moves
/// from `old_monthly` to `new_monthly` emails mid-period: the whole
/// difference. Usage carries over, so Pro (50,000) with 10,000 used moving
/// to Growth (100,000) keeps its 10,000 used and has 90,000 left; a
/// downgrade takes the difference back (the balance never goes below 0).
/// Applied to the current balance, so top-ups and prepaid-funded sends are
/// kept as they are.
pub fn plan_allowance_change(old_monthly: i32, new_monthly: i32) -> i64 {
	i64::from(new_monthly) - i64::from(old_monthly)
}

/// A plan's place for upgrade/downgrade decisions: its monthly list price
/// in cents. Enterprise (custom price) ranks above every listed plan.
pub fn plan_rank(plan: PlanId) -> i64 {
	plan_monthly_price_cents(plan).unwrap_or(i64::MAX)
}

/// A move to a cheaper plan: it waits for the period to end.
pub fn is_downgrade(from: PlanId, to: PlanId) -> bool {
	plan_rank(to) < plan_rank(from)
}

/// `rollOverPeriod`: closes the ended period and refills credits, with the
/// credits row locked and the period re-checked under the lock, so a
/// concurrent send's reservation is never reset and a period is never
/// closed twice. See [`rollover_allowance`] for what it refills.
async fn roll_over_period(
	conn: &mut PgConnection,
	organization_id: &str,
	plan: &OrgPlanRow,
	credits_id: &str,
	subscription: OrgSubscriptionRow,
	now: NaiveDateTime,
) -> anyhow::Result<(OrgCreditsRow, OrgSubscriptionRow)> {
	let locked = lock_credits(conn, credits_id).await?;
	if now < locked.current_period_end {
		// Someone else rolled this period over while we waited.
		let current = find_subscription(conn, organization_id).await?;
		return Ok((locked, current.unwrap_or(subscription)));
	}

	close_billing_period(
		conn,
		&ClosePeriod {
			organization_id,
			period_start: locked.current_period_start,
			period_end: locked.current_period_end,
			plan_id: plan.plan_id,
			included_emails: locked.monthly_credits,
			emails_used: locked.credits_used,
			polar_order_id: None,
		},
	)
	.await?;
	let (period_start, period_end) =
		advance_period(locked.current_period_start, locked.current_period_end, now);
	let current = find_subscription(conn, organization_id)
		.await?
		.unwrap_or_else(|| subscription.clone());
	let credits = refill_credits_from_plan(
		conn,
		&locked.id,
		organization_id,
		rollover_allowance(plan, &current),
		period_start,
		period_end,
	)
	.await?;
	let updated: Option<OrgSubscriptionRow> = sqlx::query_as(&format!(
		"UPDATE organization_subscription SET current_period_start = $2, current_period_end = $3, \
		 updated_at = $4 WHERE id = $1 RETURNING {SUBSCRIPTION_COLUMNS}"
	))
	.bind(&subscription.id)
	.bind(period_start)
	.bind(period_end)
	.bind(now)
	.fetch_optional(&mut *conn)
	.await?;
	Ok((credits, updated.unwrap_or(subscription)))
}

/// `getOrProvisionOrgBilling`: the org's plan, credits and subscription,
/// creating missing rows (Free plan, a first period with the plan's monthly
/// emails and an "Initial monthly credit quota" ledger entry), expiring
/// prepaid credits and rolling an ended period over.
pub async fn get_or_provision_org_billing(
	conn: &mut PgConnection,
	organization_id: &str,
) -> anyhow::Result<OrgBillingRow> {
	anyhow::ensure!(
		!organization_id.is_empty(),
		"organizationId is required for billing provisioning"
	);
	let now = now_millis();

	let mut plan = match find_org_plan(conn, organization_id).await? {
		Some(plan) => plan,
		None => {
			apply_limits_to_org_plan(conn, organization_id, &get_plan_limits(PlanId::Free)).await?
		}
	};

	let mut credits = match find_active_credits(conn, organization_id).await? {
		Some(credits) => {
			let (p, c) = expire_prepaid_credits(conn, plan, credits, now).await?;
			plan = p;
			c
		}
		None => {
			let created: Option<OrgCreditsRow> = sqlx::query_as(&format!(
				"INSERT INTO organization_credits (id, organization_id, credits_used, \
				 credits_remaining, monthly_credits, daily_emails_used, daily_window_start, \
				 current_period_start, current_period_end, status, created_at, updated_at) \
				 VALUES ($1, $2, 0, $3, $3, 0, $4, $5, $6, 'active', $5, $5) \
				 ON CONFLICT DO NOTHING RETURNING {CREDITS_COLUMNS}"
			))
			.bind(format!("ocr_{}", cuid2::create_id()))
			.bind(organization_id)
			.bind(plan.monthly_emails)
			.bind(utc_day_start(now))
			.bind(now)
			.bind(next_month(now))
			.fetch_optional(&mut *conn)
			.await?;
			match created {
				Some(created) => {
					insert_ledger_entry(
						conn,
						&LedgerEntry {
							organization_id,
							organization_credits_id: &created.id,
							entry_type: LedgerEntryType::CreditPurchased,
							delta: plan.monthly_emails,
							balance_after: plan.monthly_emails,
							reason: Some("Initial monthly credit quota"),
							reference_id: None,
						},
					)
					.await?;
					created
				}
				None => find_active_credits(conn, organization_id)
					.await?
					.context("Failed to provision organization credits")?,
			}
		}
	};

	let mut subscription = match find_subscription(conn, organization_id).await? {
		Some(subscription) => subscription,
		None => {
			let created: Option<OrgSubscriptionRow> = sqlx::query_as(&format!(
				"INSERT INTO organization_subscription (id, organization_id, plan_id, status, \
				 billing_cycle, current_period_start, current_period_end, created_at, updated_at) \
				 VALUES ($1, $2, $3::plan_id, 'active', 'monthly', $4, $5, $6, $6) \
				 ON CONFLICT DO NOTHING RETURNING {SUBSCRIPTION_COLUMNS}"
			))
			.bind(format!("osb_{}", cuid2::create_id()))
			.bind(organization_id)
			.bind(plan.plan_id.as_str())
			.bind(credits.current_period_start)
			.bind(credits.current_period_end)
			.bind(now)
			.fetch_optional(&mut *conn)
			.await?;
			match created {
				Some(created) => created,
				None => find_subscription(conn, organization_id)
					.await?
					.context("Failed to provision organization subscription")?,
			}
		}
	};

	if now >= credits.current_period_end {
		let credits_id = credits.id.clone();
		(credits, subscription) =
			roll_over_period(conn, organization_id, &plan, &credits_id, subscription, now).await?;
	}

	Ok(OrgBillingRow {
		plan,
		subscription,
		credits,
	})
}

/// Remembers that a Polar subscription ended (a `plan_change` ledger row
/// with delta 0 and reference `polar_subscription_ended:<id>`), once. An
/// ended subscription is never adopted again, even when a retried
/// `active` event for it arrives after its `revoked`.
pub async fn record_ended_subscription(
	conn: &mut PgConnection,
	billing: &OrgBillingRow,
	polar_subscription_id: &str,
) -> anyhow::Result<()> {
	let organization_id = billing.plan.organization_id.as_str();
	if db::subscription_marked_ended(conn, organization_id, polar_subscription_id).await? {
		return Ok(());
	}
	let reference = db::ended_subscription_reference(polar_subscription_id);
	insert_ledger_entry(
		conn,
		&LedgerEntry {
			organization_id,
			organization_credits_id: &billing.credits.id,
			entry_type: LedgerEntryType::PlanChange,
			delta: 0,
			balance_after: billing.credits.credits_remaining,
			reason: Some("Polar subscription ended"),
			reference_id: Some(&reference),
		},
	)
	.await?;
	Ok(())
}

/// Polar answered that the subscription we hold does not exist any more
/// (checkout's plan-change fallback): mark it ended and its status
/// `cancelled`, so the fresh checkout's subscription can be adopted. Plan
/// and credits stay until that happens; a local rollover meanwhile refills
/// only the Free allowance ([`rollover_allowance`]).
pub async fn mark_held_subscription_gone(
	db: &PgPool,
	organization_id: &str,
	polar_subscription_id: &str,
) -> anyhow::Result<()> {
	let mut tx = db.begin().await?;
	let billing = lock_org_billing(&mut tx, organization_id).await?;
	if billing.subscription.polar_subscription_id.as_deref() == Some(polar_subscription_id) {
		record_ended_subscription(&mut tx, &billing, polar_subscription_id).await?;
		sqlx::query(
			"UPDATE organization_subscription SET status = 'cancelled', \
			 canceled_at = COALESCE(canceled_at, $2), past_due_since = NULL, updated_at = $2 \
			 WHERE id = $1",
		)
		.bind(&billing.subscription.id)
		.bind(now_millis())
		.execute(&mut *tx)
		.await?;
	}
	tx.commit().await?;
	Ok(())
}

/// [`get_or_provision_org_billing`] in its own transaction.
pub async fn get_or_provision_org_billing_tx(
	db: &PgPool,
	organization_id: &str,
) -> anyhow::Result<OrgBillingRow> {
	let mut tx = db.begin().await?;
	let billing = get_or_provision_org_billing(&mut tx, organization_id).await?;
	tx.commit().await?;
	Ok(billing)
}

/// `lockOrgBilling`: billing rows with `organization_credits` locked for the
/// rest of the transaction. Every webhook write goes through this.
pub async fn lock_org_billing(
	conn: &mut PgConnection,
	organization_id: &str,
) -> anyhow::Result<OrgBillingRow> {
	let pre_locked: Option<String> = sqlx::query_scalar(
		"SELECT id FROM organization_credits WHERE organization_id = $1 AND status = 'active' \
		 FOR UPDATE",
	)
	.bind(organization_id)
	.fetch_optional(&mut *conn)
	.await?;
	let billing = get_or_provision_org_billing(conn, organization_id).await?;
	if pre_locked.is_some() {
		return Ok(billing);
	}
	// Freshly provisioned in this transaction: lock it now.
	let credits = lock_credits(conn, &billing.credits.id).await?;
	Ok(OrgBillingRow { credits, ..billing })
}

// ─── Billing port: Polar customers, credit packs, refunds ─────────────────

/// `resolveBillingContact`: `organization.billing_email` or the owner's
/// email, with `billing_name || name || owner name || email`.
pub async fn resolve_billing_contact(
	conn: &mut PgConnection,
	organization_id: &str,
) -> anyhow::Result<Option<(String, String)>> {
	let Some(row) = db::billing_contact(conn, organization_id).await? else {
		return Ok(None);
	};
	let non_empty = |v: Option<String>| v.filter(|s| !s.is_empty());
	let Some(email) = non_empty(row.billing_email).or(non_empty(row.owner_email)) else {
		return Ok(None);
	};
	let name = non_empty(row.billing_name)
		.or(non_empty(Some(row.name)))
		.or(non_empty(row.owner_name))
		.unwrap_or_else(|| email.clone());
	Ok(Some((email, name)))
}

/// `ensurePolarCustomerForOrg`: `None` when Polar is off or there is no
/// billing email; otherwise the Polar customer id, linked to the org. No
/// database connection is held during the Polar call.
pub async fn ensure_polar_customer_for_org(
	db: &PgPool,
	polar: &impl PolarBilling,
	organization_id: &str,
) -> anyhow::Result<Option<String>> {
	if !polar.enabled() {
		return Ok(None);
	}
	let contact = {
		let mut conn = db.acquire().await?;
		resolve_billing_contact(&mut conn, organization_id).await?
	};
	let Some((email, name)) = contact else {
		tracing::warn!(
			organization_id,
			"Cannot create Polar customer without a billing email"
		);
		return Ok(None);
	};
	let customer = polar
		.create_or_get_customer(organization_id, &email, &name)
		.await?;
	let mut conn = db.acquire().await?;
	link_polar_customer_to_org(&mut conn, organization_id, &customer.id).await?;
	Ok(Some(customer.id))
}

/// `shouldClaimOrganizationExternalCustomerId`: the first organization to
/// link a Polar customer owns it; another org never takes it over.
pub fn should_claim_external_customer_id(
	organization_id: &str,
	current_owner: Option<&str>,
) -> bool {
	current_owner.is_none_or(|owner| owner == organization_id)
}

/// `linkPolarCustomerToOrg`. Returns whether the org claimed the customer.
///
/// The claim runs in a savepoint: the TS caught the unique violation inside
/// the webhook transaction, which Postgres had already aborted, so every
/// later statement of that delivery failed.
pub async fn link_polar_customer_to_org(
	conn: &mut PgConnection,
	organization_id: &str,
	polar_customer_id: &str,
) -> anyhow::Result<bool> {
	let now = now_millis();
	let owner = db::polar_customer_owner(&mut *conn, polar_customer_id).await?;
	let claimed = should_claim_external_customer_id(organization_id, owner.as_deref());
	if claimed && owner.is_none() {
		let mut savepoint = conn.begin().await?;
		match db::claim_polar_customer(&mut savepoint, organization_id, polar_customer_id, now)
			.await
		{
			Ok(()) => savepoint.commit().await?,
			Err(error) if is_unique_violation(&error) => savepoint.rollback().await?,
			Err(error) => return Err(error.into()),
		}
	}
	db::set_subscription_polar_customer(conn, organization_id, polar_customer_id, now).await?;
	Ok(claimed)
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
	matches!(error, sqlx::Error::Database(e) if e.code().as_deref() == Some("23505"))
}

/// `toLocaleString("en-US")` for a count: `10000` → `10,000`.
pub fn thousands(n: i64) -> String {
	let digits = n.unsigned_abs().to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
	if n < 0 {
		out.push('-');
	}
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// `usablePrepaidCredits` in SQL, for updates computed from the locked row.
const USABLE_PREPAID_SQL: &str =
	"CASE WHEN prepaid_credits > 0 AND prepaid_expires_at > $3 THEN prepaid_credits ELSE 0 END";

async fn find_grant(
	conn: &mut PgConnection,
	organization_id: &str,
	order_id: &str,
) -> sqlx::Result<Option<i32>> {
	sqlx::query_scalar(
		"SELECT delta FROM credit_ledger WHERE organization_id = $1 \
		 AND entry_type = 'credit_purchased' AND reference_id = $2 LIMIT 1",
	)
	.bind(organization_id)
	.bind(order_id)
	.fetch_optional(conn)
	.await
}

/// Result of [`grant_prepaid_credits`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepaidGrant {
	pub granted: bool,
	pub balance: i32,
	pub expires_at: Option<NaiveDateTime>,
}

/// `grantPrepaidCredits`: adds a paid credit pack. Credits are spent after
/// the monthly allowance and last `VALIDITY_MONTHS` from this purchase;
/// buying again extends the whole balance. A Free org moves to Pay as you
/// go. Idempotent per Polar order (checked with the credits row locked).
///
/// A refund that arrived before this grant left a pending step
/// (`polar_refund_pending:<order>:<cents>`, see
/// [`revoke_refunded_credits`]); it is applied right after the grant, in
/// the same transaction, with `emails_to_revoke` as for a refund. The TS
/// dropped such a refund, so a delayed `order.paid` granted a refunded pack
/// in full.
pub async fn grant_prepaid_credits(
	conn: &mut PgConnection,
	organization_id: &str,
	emails: i32,
	order_id: &str,
	emails_to_revoke: impl Fn(i32, i64) -> i32,
	now: NaiveDateTime,
) -> anyhow::Result<PrepaidGrant> {
	anyhow::ensure!(emails > 0, "a credit grant must be positive");
	let billing = lock_org_billing(conn, organization_id).await?;
	if find_grant(conn, organization_id, order_id).await?.is_some() {
		return Ok(PrepaidGrant {
			granted: false,
			balance: billing.credits.prepaid_credits,
			expires_at: billing.credits.prepaid_expires_at,
		});
	}

	let fresh = add_months_utc(now, credit_pack::VALIDITY_MONTHS);
	let (balance, expires_at): (i32, Option<NaiveDateTime>) = sqlx::query_as(&format!(
		"UPDATE organization_credits SET prepaid_credits = ({USABLE_PREPAID_SQL}) + $2, \
		 prepaid_expires_at = GREATEST(prepaid_expires_at, $4), updated_at = $3 \
		 WHERE id = $1 RETURNING prepaid_credits, prepaid_expires_at"
	))
	.bind(&billing.credits.id)
	.bind(emails)
	.bind(now)
	.bind(fresh)
	.fetch_one(&mut *conn)
	.await?;

	let reason = format!("Bought {} email credits", thousands(emails.into()));
	insert_ledger_entry(
		conn,
		&LedgerEntry {
			organization_id,
			organization_credits_id: &billing.credits.id,
			entry_type: LedgerEntryType::CreditPurchased,
			delta: emails,
			balance_after: balance,
			reason: Some(&reason),
			reference_id: Some(order_id),
		},
	)
	.await?;

	if billing.plan.plan_id == PlanId::Free {
		change_org_plan(conn, organization_id, PlanId::Payg).await?;
		set_subscription_plan(conn, organization_id, PlanId::Payg, now).await?;
	}

	let pending = db::ledger_references_with_prefix(
		conn,
		organization_id,
		LedgerEntryType::Refund.as_str(),
		&pending_refund_reference_prefix(order_id),
	)
	.await?;
	let pending_cents = previous_refund_cents(&pending);
	if pending_cents > 0 {
		let revoked = revoke_refunded_credits(
			conn,
			organization_id,
			order_id,
			pending_cents,
			emails_to_revoke,
			now,
		)
		.await?;
		let expires_at =
			sqlx::query_scalar("SELECT prepaid_expires_at FROM organization_credits WHERE id = $1")
				.bind(&billing.credits.id)
				.fetch_one(&mut *conn)
				.await?;
		return Ok(PrepaidGrant {
			granted: true,
			balance: revoked.balance,
			expires_at,
		});
	}
	Ok(PrepaidGrant {
		granted: true,
		balance,
		expires_at,
	})
}

/// Result of [`revoke_refunded_credits`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundRevocation {
	pub revoked: i32,
	pub shortfall: i32,
	pub balance: i32,
	/// `not_granted` or `already_processed`.
	pub skipped: Option<&'static str>,
}

/// Ledger reference for a refund step: order id plus cumulative cents.
fn refund_reference_prefix(order_id: &str) -> String {
	format!("polar_refund:{order_id}:")
}

/// Ledger reference for a refund that arrived before the order's grant:
/// recorded with delta 0 and applied by [`grant_prepaid_credits`].
fn pending_refund_reference_prefix(order_id: &str) -> String {
	format!("polar_refund_pending:{order_id}:")
}

/// Escapes `%`, `_` and `\` for `LIKE … ESCAPE '\'`.
pub fn escape_like(value: &str) -> String {
	let mut out = String::with_capacity(value.len());
	for c in value.chars() {
		if matches!(c, '\\' | '%' | '_') {
			out.push('\\');
		}
		out.push(c);
	}
	out
}

/// The largest cumulative refund already recorded for the order.
fn previous_refund_cents(references: &[Option<String>]) -> i64 {
	references
		.iter()
		.filter_map(|r| r.as_deref()?.rsplit(':').next()?.parse::<i64>().ok())
		.fold(0, i64::max)
}

/// `revokeRefundedCredits`: takes back the unspent prepaid credits of a
/// refunded credit pack. Polar reports the refunded amount as a running
/// total per order, so each distinct total is one `refund` ledger step
/// (`polar_refund:<order>:<cents>`) and a redelivery or an older total is a
/// no-op. The balance never goes below zero; credits already spent are the
/// shortfall, recorded in the ledger reason. `emails_to_revoke(granted,
/// cents)` is the running total of credits owed for a cumulative refund.
pub async fn revoke_refunded_credits(
	conn: &mut PgConnection,
	organization_id: &str,
	order_id: &str,
	refunded_cents: i64,
	emails_to_revoke: impl Fn(i32, i64) -> i32,
	now: NaiveDateTime,
) -> anyhow::Result<RefundRevocation> {
	let billing = lock_org_billing(conn, organization_id).await?;
	let unchanged = |skipped| RefundRevocation {
		revoked: 0,
		shortfall: 0,
		balance: billing.credits.prepaid_credits,
		skipped: Some(skipped),
	};
	let Some(granted) = find_grant(conn, organization_id, order_id).await? else {
		// The refund came first (deliveries retry on separate schedules).
		// Remember it, so the grant, when it lands, gives back only the
		// unrefunded share. The TS stored nothing and the late grant kept
		// the whole refunded pack.
		if refunded_cents > 0 {
			let reference = format!(
				"{}{refunded_cents}",
				pending_refund_reference_prefix(order_id)
			);
			if !db::ledger_reference_exists(
				conn,
				organization_id,
				LedgerEntryType::Refund.as_str(),
				&reference,
			)
			.await?
			{
				insert_ledger_entry(
					conn,
					&LedgerEntry {
						organization_id,
						organization_credits_id: &billing.credits.id,
						entry_type: LedgerEntryType::Refund,
						delta: 0,
						balance_after: billing.credits.prepaid_credits,
						reason: Some("Credit pack refunded before its credits were granted"),
						reference_id: Some(&reference),
					},
				)
				.await?;
			}
		}
		return Ok(unchanged("not_granted"));
	};

	let prefix = refund_reference_prefix(order_id);
	let references = db::ledger_references_with_prefix(
		conn,
		organization_id,
		LedgerEntryType::Refund.as_str(),
		&prefix,
	)
	.await?;
	let previous_cents = previous_refund_cents(&references);
	if refunded_cents <= previous_cents {
		return Ok(unchanged("already_processed"));
	}

	// Only the increase since the last recorded step: the total owed now
	// minus what earlier steps accounted for (taken or short), so a
	// shortfall is never collected later from newer packs.
	let owed = (emails_to_revoke(granted, refunded_cents)
		- emails_to_revoke(granted, previous_cents))
	.max(0);
	let (available, balance): (i32, i32) = sqlx::query_as(&format!(
		"WITH before AS (SELECT id, {USABLE_PREPAID_SQL} AS usable FROM organization_credits \
		 WHERE id = $1 FOR UPDATE) \
		 UPDATE organization_credits c SET prepaid_credits = GREATEST(0, before.usable - $2), \
		 updated_at = $3 FROM before WHERE c.id = before.id \
		 RETURNING before.usable, c.prepaid_credits"
	))
	.bind(&billing.credits.id)
	.bind(owed)
	.bind(now)
	.fetch_one(&mut *conn)
	.await?;
	let revoked = available - balance;
	let shortfall = owed - revoked;

	let reason = if shortfall > 0 {
		format!(
			"Credit pack refunded: revoked {} credits ({} already used)",
			thousands(revoked.into()),
			thousands(shortfall.into())
		)
	} else {
		format!(
			"Credit pack refunded: revoked {} credits",
			thousands(revoked.into())
		)
	};
	let reference = format!("{prefix}{refunded_cents}");
	insert_ledger_entry(
		conn,
		&LedgerEntry {
			organization_id,
			organization_credits_id: &billing.credits.id,
			entry_type: LedgerEntryType::Refund,
			delta: -revoked,
			balance_after: balance,
			reason: Some(&reason),
			reference_id: Some(&reference),
		},
	)
	.await?;

	// Nothing prepaid left: a Pay as you go org goes back to Free, as when
	// its credits expire.
	if balance == 0 && billing.plan.plan_id == PlanId::Payg {
		sqlx::query(
			"UPDATE organization_credits SET prepaid_expires_at = NULL, updated_at = $2 WHERE id = $1",
		)
		.bind(&billing.credits.id)
		.bind(now)
		.execute(&mut *conn)
		.await?;
		change_org_plan(conn, organization_id, PlanId::Free).await?;
		set_subscription_plan(conn, organization_id, PlanId::Free, now).await?;
	}

	Ok(RefundRevocation {
		revoked,
		shortfall,
		balance,
		skipped: None,
	})
}

#[cfg(test)]
mod tests {
	use reloop_service::{
		billing::iso,
		org_plan::{OrgPlanRow, PLAN_COLUMNS},
	};

	use super::*;

	#[test]
	fn downgrades_are_moves_to_a_cheaper_plan() {
		assert!(is_downgrade(PlanId::Startup, PlanId::Individual));
		assert!(is_downgrade(PlanId::Individual, PlanId::Free));
		assert!(is_downgrade(PlanId::Enterprise, PlanId::Startup));
		assert!(!is_downgrade(PlanId::Individual, PlanId::Startup));
		assert!(!is_downgrade(PlanId::Startup, PlanId::Startup));
		assert!(!is_downgrade(PlanId::Startup, PlanId::Enterprise));
	}

	#[test]
	fn plan_changes_move_the_allowance_by_the_whole_difference() {
		// Pro → Growth: 50,000 more, whatever the day.
		assert_eq!(plan_allowance_change(50_000, 100_000), 50_000);
		// Growth → Pro: 50,000 back.
		assert_eq!(plan_allowance_change(100_000, 50_000), -50_000);
		assert_eq!(plan_allowance_change(50_000, 50_000), 0);
		assert_eq!(plan_allowance_change(0, i32::MAX), i64::from(i32::MAX));
		assert_eq!(
			plan_allowance_change(i32::MAX, i32::MIN),
			i64::from(i32::MIN) - i64::from(i32::MAX)
		);
	}

	/// Provisioning, idempotence and rollover against the local Postgres,
	/// rolled back.
	#[tokio::test]
	async fn provisions_once_and_rolls_periods_over() {
		let Some(db) = crate::test_support::local_db().await else {
			return;
		};
		let mut tx = db.begin().await.unwrap();
		let org = format!("org_test_{}", cuid2::create_id());
		let now = now_millis();
		sqlx::query(
			"INSERT INTO organization (id, name, slug, created_at, updated_at) VALUES ($1, $1, $1, $2, $2)",
		)
		.bind(&org)
		.bind(now)
		.execute(&mut *tx)
		.await
		.unwrap();

		let first = get_or_provision_org_billing(&mut tx, &org).await.unwrap();
		assert_eq!(first.plan.plan_id, PlanId::Free);
		assert_eq!(first.credits.credits_remaining, 6_000);
		assert_eq!(first.subscription.status, "active");
		let again = get_or_provision_org_billing(&mut tx, &org).await.unwrap();
		assert_eq!(again.credits.id, first.credits.id);
		assert_eq!(again.subscription.id, first.subscription.id);

		// End the period two months ago: one rollover, one closed period.
		let start = reloop_service::billing::add_months_utc(now, -3);
		let end = reloop_service::billing::add_months_utc(now, -2);
		sqlx::query(
			"UPDATE organization_credits SET current_period_start = $2, current_period_end = $3, \
			 credits_used = 42 WHERE id = $1",
		)
		.bind(&first.credits.id)
		.bind(start)
		.bind(end)
		.execute(&mut *tx)
		.await
		.unwrap();
		let rolled = lock_org_billing(&mut tx, &org).await.unwrap();
		assert!(
			rolled.credits.current_period_end > now,
			"{}",
			iso(rolled.credits.current_period_end)
		);
		assert_eq!(rolled.credits.credits_used, 0);
		assert_eq!(
			rolled.subscription.current_period_end,
			rolled.credits.current_period_end
		);
		let used: i32 =
			sqlx::query_scalar("SELECT emails_used FROM billing_period WHERE organization_id = $1")
				.bind(&org)
				.fetch_one(&mut *tx)
				.await
				.unwrap();
		assert_eq!(used, 42);

		// Expired prepaid credits on Pay as you go: voided, back to Free.
		let _: OrgPlanRow = sqlx::query_as(&format!(
			"UPDATE organization_plan SET plan_id = 'payg' WHERE organization_id = $1 RETURNING {PLAN_COLUMNS}"
		))
		.bind(&org)
		.fetch_one(&mut *tx)
		.await
		.unwrap();
		sqlx::query(
			"UPDATE organization_credits SET prepaid_credits = 500, prepaid_expires_at = $2 WHERE id = $1",
		)
		.bind(&first.credits.id)
		.bind(now - chrono::Duration::seconds(1))
		.execute(&mut *tx)
		.await
		.unwrap();
		let expired = get_or_provision_org_billing(&mut tx, &org).await.unwrap();
		assert_eq!(expired.credits.prepaid_credits, 0);
		assert_eq!(expired.credits.prepaid_expires_at, None);
		assert_eq!(expired.plan.plan_id, PlanId::Free);
		assert_eq!(expired.subscription.plan_id, PlanId::Free);
		tx.rollback().await.unwrap();
	}
}
