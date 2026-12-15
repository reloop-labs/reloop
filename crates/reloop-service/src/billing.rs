//! Billing rules shared by the services that charge or show credits: period
//! date math (`@reloop/db/billing-period`), prepaid credits
//! (`usablePrepaidCredits`, `utcDayStart` from `@reloop/db/reserve-send-credits`),
//! credit packs, plan prices and names, and the Polar status mapping
//! (`@reloop/pricing`'s `catalog.ts` and `index.ts`), and `isSelfHosted`.
//!
//! Money is integer cents and credit counts are integers: nothing here uses
//! floating point. Timestamps are `NaiveDateTime` holding UTC, like the
//! `timestamp` columns they come from.

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Timelike, Utc};

use crate::pricing::PlanId;

/// `Date.now()` as stored: UTC, millisecond precision.
pub fn now_millis() -> NaiveDateTime {
	truncate_millis(Utc::now().naive_utc())
}

/// Drops sub-millisecond precision, as a JS `Date` would.
pub fn truncate_millis(at: NaiveDateTime) -> NaiveDateTime {
	let nanos = at.nanosecond() % 1_000_000_000;
	at.with_nanosecond(nanos - nanos % 1_000_000).unwrap_or(at)
}

/// `Date.toISOString()` for a UTC timestamp column.
pub fn iso(at: NaiveDateTime) -> String {
	DateTime::<Utc>::from_naive_utc_and_offset(at, Utc)
		.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn days_in_month(year: i32, month: u32) -> u32 {
	let (next_year, next_month) = if month == 12 {
		(year + 1, 1)
	} else {
		(year, month + 1)
	};
	NaiveDate::from_ymd_opt(next_year, next_month, 1)
		.and_then(|d| d.pred_opt())
		.map_or(28, |d| d.day())
}

/// `addMonthsUtc`: `months` calendar months later (or earlier), clamping the
/// day to the target month's last day (Jan 31 + 1 month = Feb 28/29), time of
/// day unchanged.
pub fn add_months_utc(from: NaiveDateTime, months: i32) -> NaiveDateTime {
	let total = from.year() * 12 + from.month0() as i32 + months;
	let year = total.div_euclid(12);
	let month = total.rem_euclid(12) as u32 + 1;
	let day = from.day().min(days_in_month(year, month));
	NaiveDate::from_ymd_opt(year, month, day)
		.map(|date| date.and_time(from.time()))
		.unwrap_or(from)
}

/// `nextMonth` in `@reloop/db/org-plan-change`.
pub fn next_month(from: NaiveDateTime) -> NaiveDateTime {
	add_months_utc(from, 1)
}

/// `advancePeriod`: rolls an expired period forward from its own anchor
/// (not from `now`), skipping whole months that passed without activity.
/// Months count from the anchor so a 31st keeps landing on month ends.
pub fn advance_period(
	period_start: NaiveDateTime,
	period_end: NaiveDateTime,
	now: NaiveDateTime,
) -> (NaiveDateTime, NaiveDateTime) {
	let anchor = period_start;
	let mut start = period_start;
	let mut end = period_end;
	let mut months = 1;
	while end <= now {
		start = end;
		months += 1;
		end = add_months_utc(anchor, months);
		if end <= start {
			end = add_months_utc(start, 1);
		}
	}
	(start, end)
}

/// `utcDayStart`: midnight UTC of `now`'s day.
pub fn utc_day_start(now: NaiveDateTime) -> NaiveDateTime {
	now.date().and_hms_opt(0, 0, 0).unwrap_or(now)
}

/// `usablePrepaidCredits`: the pay-as-you-go balance, or 0 once it expired.
pub fn usable_prepaid_credits(
	prepaid_credits: i32,
	prepaid_expires_at: Option<NaiveDateTime>,
	now: NaiveDateTime,
) -> i32 {
	match prepaid_expires_at {
		Some(expires) if prepaid_credits > 0 && expires > now => prepaid_credits,
		_ => 0,
	}
}

/// `hasActivePrepaid`: prepaid credits that have not expired (any balance).
pub fn has_active_prepaid(prepaid_expires_at: Option<NaiveDateTime>, now: NaiveDateTime) -> bool {
	prepaid_expires_at.is_some_and(|expires| expires > now)
}

/// `creditPack`: one-time email credits (pay as you go).
pub mod credit_pack {
	/// $0.50 per 1,000 emails.
	pub const CENTS_PER_THOUSAND: i64 = 50;
	pub const VALIDITY_MONTHS: i32 = 6;
	pub const MIN_EMAILS: i64 = 3_000;
	pub const MAX_EMAILS: i64 = 100_000;
	pub const STEP_EMAILS: i64 = 1_000;
}

/// `isValidCreditPackSize`.
pub fn is_valid_credit_pack_size(emails: i64) -> bool {
	(credit_pack::MIN_EMAILS..=credit_pack::MAX_EMAILS).contains(&emails)
		&& emails % credit_pack::STEP_EMAILS == 0
}

/// `creditPackPriceCents`: `Math.round(emails / 1000 * 0.5 * 100)`, in exact
/// integer arithmetic (half rounds up, as `Math.round` does for positives).
pub fn credit_pack_price_cents(emails: i64) -> i64 {
	let numerator = emails.max(0) * credit_pack::CENTS_PER_THOUSAND;
	(numerator + credit_pack::STEP_EMAILS / 2) / credit_pack::STEP_EMAILS
}

/// `closePeriodSnapshot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeriodSnapshot {
	pub included_emails: i32,
	pub emails_used: i32,
	pub emails_overage: i32,
	pub unused_emails: i32,
}

pub fn close_period_snapshot(included_emails: i32, emails_used: i32) -> PeriodSnapshot {
	PeriodSnapshot {
		included_emails,
		emails_used,
		emails_overage: emails_used.saturating_sub(included_emails).max(0),
		unused_emails: included_emails.saturating_sub(emails_used).max(0),
	}
}

/// `isCheckoutPlanId`: the plans sold through hosted checkout.
pub fn is_checkout_plan_id(id: &str) -> bool {
	matches!(id, "individual" | "startup")
}

/// `planDisplayName`.
pub fn plan_display_name(plan: PlanId) -> &'static str {
	match plan {
		PlanId::Free => "Free",
		PlanId::Individual => "Pro",
		PlanId::Startup => "Growth",
		PlanId::Enterprise => "Enterprise",
		PlanId::Payg => "Pay as you go",
	}
}

/// `getPlanById(id)?.monthlyPrice ?? 0` in cents; `None` is `null`
/// (Enterprise, priced by sales). Pay as you go is not a pricing tier, so 0.
pub fn plan_monthly_price_cents(plan: PlanId) -> Option<i64> {
	match plan {
		PlanId::Free | PlanId::Payg => Some(0),
		PlanId::Individual => Some(1_000),
		PlanId::Startup => Some(2_000),
		PlanId::Enterprise => None,
	}
}

/// `basePriceUsd`: `monthlyPrice.toFixed(2)`, or `"custom"`.
pub fn base_price_usd(plan: PlanId) -> String {
	match plan_monthly_price_cents(plan) {
		Some(cents) => format!("{}.{:02}", cents / 100, cents % 100),
		None => "custom".to_string(),
	}
}

/// `subscription_status` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionStatus {
	Active,
	PastDue,
	Cancelled,
	Trialing,
	Paused,
}

impl SubscriptionStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Active => "active",
			Self::PastDue => "past_due",
			Self::Cancelled => "cancelled",
			Self::Trialing => "trialing",
			Self::Paused => "paused",
		}
	}
}

/// `mapPolarSubscriptionStatus`: `None` for statuses we do not know or must
/// not act on (`incomplete`).
pub fn map_polar_subscription_status(status: &str) -> Option<SubscriptionStatus> {
	use SubscriptionStatus::*;
	Some(match status {
		"trialing" => Trialing,
		"active" => Active,
		"past_due" | "unpaid" => PastDue,
		"canceled" | "cancelled" | "incomplete_expired" | "revoked" => Cancelled,
		"paused" => Paused,
		_ => return None,
	})
}

/// `polarStatusGrantsPaidPlan`: only `active` proves the subscription is paid.
pub fn polar_status_grants_paid_plan(status: &str) -> bool {
	status == "active"
}

/// `SELF_HOSTED_MAX_ATTACHMENT_BYTES`.
pub const SELF_HOSTED_MAX_ATTACHMENT_BYTES: i64 = 10 * 1024 * 1024;

/// `isSelfHosted`: `SELF_HOSTED=true|1`.
pub fn is_self_hosted() -> bool {
	matches!(std::env::var("SELF_HOSTED").as_deref(), Ok("true" | "1"))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn at(s: &str) -> NaiveDateTime {
		DateTime::parse_from_rfc3339(s).unwrap().naive_utc()
	}

	#[test]
	fn months_clamp_to_the_last_day() {
		assert_eq!(
			add_months_utc(at("2026-01-31T10:20:30.123Z"), 1),
			at("2026-02-28T10:20:30.123Z")
		);
		assert_eq!(
			add_months_utc(at("2028-01-31T00:00:00Z"), 1),
			at("2028-02-29T00:00:00Z")
		);
		assert_eq!(
			add_months_utc(at("2026-11-15T00:00:00Z"), 3),
			at("2027-02-15T00:00:00Z")
		);
		assert_eq!(
			add_months_utc(at("2026-01-15T00:00:00Z"), -1),
			at("2025-12-15T00:00:00Z")
		);
		assert_eq!(
			add_months_utc(at("2026-08-31T00:00:00Z"), 6),
			at("2027-02-28T00:00:00Z")
		);
	}

	#[test]
	fn periods_advance_from_their_anchor() {
		// One period passed.
		assert_eq!(
			advance_period(
				at("2026-01-31T00:00:00Z"),
				at("2026-02-28T00:00:00Z"),
				at("2026-03-01T00:00:00Z")
			),
			(at("2026-02-28T00:00:00Z"), at("2026-03-31T00:00:00Z"))
		);
		// Several idle months are skipped, still anchored on the 31st.
		assert_eq!(
			advance_period(
				at("2026-01-31T00:00:00Z"),
				at("2026-02-28T00:00:00Z"),
				at("2026-05-02T00:00:00Z")
			),
			(at("2026-04-30T00:00:00Z"), at("2026-05-31T00:00:00Z"))
		);
		// Not ended yet: unchanged.
		assert_eq!(
			advance_period(
				at("2026-01-10T00:00:00Z"),
				at("2026-02-10T00:00:00Z"),
				at("2026-02-01T00:00:00Z")
			),
			(at("2026-01-10T00:00:00Z"), at("2026-02-10T00:00:00Z"))
		);
	}

	#[test]
	fn prepaid_credits_expire() {
		let now = at("2026-06-01T00:00:00Z");
		assert_eq!(
			usable_prepaid_credits(500, Some(at("2026-07-01T00:00:00Z")), now),
			500
		);
		assert_eq!(usable_prepaid_credits(500, Some(now), now), 0);
		assert_eq!(usable_prepaid_credits(500, None, now), 0);
		assert_eq!(
			usable_prepaid_credits(-3, Some(at("2026-07-01T00:00:00Z")), now),
			0
		);
		assert!(has_active_prepaid(Some(at("2026-07-01T00:00:00Z")), now));
		assert!(!has_active_prepaid(Some(now), now));
		assert_eq!(utc_day_start(at("2026-06-01T23:59:59.999Z")), now);
	}

	#[test]
	fn credit_packs_are_priced_in_exact_cents() {
		assert!(is_valid_credit_pack_size(3_000));
		assert!(is_valid_credit_pack_size(100_000));
		assert!(is_valid_credit_pack_size(42_000));
		assert!(!is_valid_credit_pack_size(2_000));
		assert!(!is_valid_credit_pack_size(3_500));
		assert!(!is_valid_credit_pack_size(101_000));
		assert!(!is_valid_credit_pack_size(0));
		assert!(!is_valid_credit_pack_size(-3_000));
		assert_eq!(credit_pack_price_cents(3_000), 150);
		assert_eq!(credit_pack_price_cents(10_000), 500);
		assert_eq!(credit_pack_price_cents(100_000), 5_000);
		// Math.round(1.5 * 0.5 * 100) = 75; Math.round(0.01 * 50) = 1 (0.5 up).
		assert_eq!(credit_pack_price_cents(1_500), 75);
		assert_eq!(credit_pack_price_cents(10), 1);
	}

	#[test]
	fn period_snapshot_splits_overage_and_unused() {
		assert_eq!(
			close_period_snapshot(6_000, 7_500),
			PeriodSnapshot {
				included_emails: 6_000,
				emails_used: 7_500,
				emails_overage: 1_500,
				unused_emails: 0
			}
		);
		assert_eq!(close_period_snapshot(6_000, 100).unused_emails, 5_900);
	}

	#[test]
	fn plan_names_and_prices_match_the_pricing_package() {
		assert_eq!(plan_display_name(PlanId::Individual), "Pro");
		assert_eq!(plan_display_name(PlanId::Payg), "Pay as you go");
		assert_eq!(base_price_usd(PlanId::Free), "0.00");
		assert_eq!(base_price_usd(PlanId::Individual), "10.00");
		assert_eq!(base_price_usd(PlanId::Startup), "20.00");
		assert_eq!(base_price_usd(PlanId::Payg), "0.00");
		assert_eq!(base_price_usd(PlanId::Enterprise), "custom");
		assert!(is_checkout_plan_id("individual"));
		assert!(is_checkout_plan_id("startup"));
		assert!(!is_checkout_plan_id("enterprise"));
		assert!(!is_checkout_plan_id("free"));
	}

	#[test]
	fn polar_statuses_map_like_the_catalog() {
		assert_eq!(
			map_polar_subscription_status("canceled"),
			Some(SubscriptionStatus::Cancelled)
		);
		assert_eq!(
			map_polar_subscription_status("unpaid"),
			Some(SubscriptionStatus::PastDue)
		);
		assert_eq!(
			map_polar_subscription_status("revoked"),
			Some(SubscriptionStatus::Cancelled)
		);
		assert_eq!(map_polar_subscription_status("incomplete"), None);
		assert_eq!(map_polar_subscription_status("toString"), None);
		assert!(polar_status_grants_paid_plan("active"));
		assert!(!polar_status_grants_paid_plan("trialing"));
		assert!(!polar_status_grants_paid_plan("past_due"));
	}

	#[test]
	fn iso_matches_to_iso_string() {
		assert_eq!(
			iso(at("2026-06-01T10:00:00.5Z")),
			"2026-06-01T10:00:00.500Z"
		);
		let now = now_millis();
		assert_eq!(now.nanosecond() % 1_000_000, 0);
	}
}
