//! What follows a credit charge, for sends and received mail alike, port of
//! `lib/usage-events.ts`: `usage.updated`, Polar overage metering and
//! `quota.exceeded` / `quota.warning`.
//!
//! The charge is already committed when this runs, so every step is best
//! effort and independent: a failed `usage.updated` publish no longer skips
//! the Polar meter (the TS threw out before metering, losing overage
//! revenue), and failures are logged, never returned.
//!
//! Integer math only: the warning threshold is `used * 10 >= monthly * 8`,
//! and `percentage` is the ratio rounded half up in integers. A plan with
//! `monthly_credits == 0` gets no warning (the TS divided by zero and sent
//! `Infinity`, which JSON turns into `null`).

use chrono::NaiveDateTime;
use reloop_service::{
	billing::{iso, now_millis, utc_day_start},
	bus::events,
};

use crate::{
	db::credits as db,
	models::{QuotaExceededPayload, QuotaWarningPayload, UsageUpdatedPayload},
	polar::PolarBilling,
	state::AppState,
};

/// `UsageSnapshot`: counters after the charge.
#[derive(Debug, Clone)]
pub struct UsageSnapshot {
	pub credits_used: i32,
	pub credits_remaining: i32,
	pub monthly_credits: i32,
	pub period_start: NaiveDateTime,
	pub period_end: NaiveDateTime,
	pub overage_enabled: bool,
	/// Unexpired pay-as-you-go balance left after this charge.
	pub prepaid_remaining: Option<i32>,
}

/// The quota event a snapshot calls for, if any.
#[derive(Debug, Clone)]
pub enum QuotaEvent {
	Exceeded(QuotaExceededPayload),
	Warning(QuotaWarningPayload),
}

/// `Math.round(used / monthly * 100)` for non-negative integers.
fn usage_percentage(used: i64, monthly: i64) -> i64 {
	(used * 200 + monthly) / (2 * monthly)
}

/// The quota rules: exceeded once the monthly pool and prepaid credits are
/// both spent; otherwise, without prepaid credits, a warning at 80% used.
pub fn quota_event(organization_id: &str, snap: &UsageSnapshot) -> Option<QuotaEvent> {
	let prepaid = i64::from(snap.prepaid_remaining.unwrap_or(0).max(0));
	let used = i64::from(snap.credits_used);
	let monthly = i64::from(snap.monthly_credits);
	if i64::from(snap.credits_remaining) + prepaid <= 0 {
		return Some(QuotaEvent::Exceeded(QuotaExceededPayload {
			organization_id: organization_id.to_string(),
			credits_used: used,
			monthly_credits: monthly,
		}));
	}
	if prepaid == 0 && monthly > 0 && used >= 0 && used * 10 >= monthly * 8 {
		return Some(QuotaEvent::Warning(QuotaWarningPayload {
			// The email service resolves recipients from organizationId.
			email: String::new(),
			percentage: usage_percentage(used, monthly),
			resource_type: "email_credits".to_string(),
			organization_id: organization_id.to_string(),
			credits_used: used,
			monthly_credits: monthly,
			period_end: iso(snap.period_end),
		}));
	}
	None
}

/// Whether a charge is metered to Polar: billing on, an overage plan, and
/// credits charged from the plan (prepaid credits are already paid for).
pub fn should_meter(polar_enabled: bool, snap: &UsageSnapshot, charged: i64) -> bool {
	polar_enabled && snap.overage_enabled && charged > 0
}

/// `publishUsageAfterCharge`. `charge_id` is the stable id of what was
/// charged (`email:<logId>`, `inbound:<id>`): Polar dedupes on it.
/// `charged` excludes prepaid credits (already paid for).
pub async fn publish_usage_after_charge(
	state: &AppState,
	organization_id: &str,
	charge_id: &str,
	charged: i64,
	snapshot: &UsageSnapshot,
) {
	let snap = snapshot;
	// Midnight UTC (the TS used the server's local midnight; servers run UTC).
	match db::email_sends_since(&state.db, organization_id, utc_day_start(now_millis())).await {
		Ok(emails_sent_today) => {
			let payload = UsageUpdatedPayload {
				organization_id: organization_id.to_string(),
				credits_used: snap.credits_used.into(),
				credits_remaining: snap.credits_remaining.into(),
				monthly_credits: snap.monthly_credits.into(),
				period_start: iso(snap.period_start),
				period_end: iso(snap.period_end),
				emails_sent_today,
			};
			if let Err(error) = state.bus.publish(events::USAGE_UPDATED, &payload).await {
				tracing::error!(organization_id, error = %format!("{error:#}"), "Failed to publish USAGE_UPDATED");
			}
		}
		Err(error) => {
			tracing::error!(organization_id, error = %error, "Failed to count today's sends for USAGE_UPDATED");
		}
	}

	if should_meter(state.polar.enabled(), snap, charged)
		&& let Err(error) = state
			.polar
			.ingest_email_events(organization_id, charged, charge_id)
			.await
	{
		tracing::error!(organization_id, error = %error, "Failed to ingest Polar usage events");
	}

	match quota_event(organization_id, snap) {
		Some(QuotaEvent::Exceeded(payload)) => {
			if let Err(error) = state.bus.publish(events::QUOTA_EXCEEDED, &payload).await {
				tracing::error!(organization_id, error = %format!("{error:#}"), "Failed to publish QUOTA_EXCEEDED");
			}
			tracing::warn!(organization_id, "Quota exceeded — published QUOTA_EXCEEDED");
		}
		Some(QuotaEvent::Warning(payload)) => {
			if let Err(error) = state.bus.publish(events::QUOTA_WARNING, &payload).await {
				tracing::error!(organization_id, error = %format!("{error:#}"), "Failed to publish QUOTA_WARNING");
			}
			tracing::warn!(
				organization_id,
				percentage = payload.percentage,
				"Quota warning threshold reached"
			);
		}
		None => {}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn snap(used: i32, remaining: i32, monthly: i32, prepaid: Option<i32>) -> UsageSnapshot {
		let at = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
			.unwrap()
			.naive_utc();
		UsageSnapshot {
			credits_used: used,
			credits_remaining: remaining,
			monthly_credits: monthly,
			period_start: at,
			period_end: at + chrono::Duration::days(31),
			overage_enabled: true,
			prepaid_remaining: prepaid,
		}
	}

	#[test]
	fn no_event_below_eighty_percent() {
		assert!(quota_event("org", &snap(79, 21, 100, None)).is_none());
	}

	#[test]
	fn warns_at_eighty_percent_with_the_figures_the_mailer_needs() {
		let Some(QuotaEvent::Warning(w)) =
			quota_event("org_1", &snap(8_200, 1_800, 10_000, Some(0)))
		else {
			panic!();
		};
		assert_eq!(w.percentage, 82);
		assert_eq!(w.resource_type, "email_credits");
		assert_eq!(w.organization_id, "org_1");
		assert_eq!(w.monthly_credits, 10_000);
		assert_eq!(w.period_end, "2026-02-01T00:00:00.000Z");
		let json = serde_json::to_value(&w).unwrap();
		assert_eq!(json["email"], "");
		assert_eq!(json["creditsUsed"], 8_200);
	}

	#[test]
	fn percentages_round_half_up() {
		assert_eq!(usage_percentage(805, 1000), 81);
		assert_eq!(usage_percentage(804, 1000), 80);
		assert_eq!(usage_percentage(2, 3), 67);
	}

	#[test]
	fn exceeded_when_pool_and_prepaid_are_spent() {
		assert!(matches!(
			quota_event("org", &snap(100, 0, 100, Some(0))),
			Some(QuotaEvent::Exceeded(_))
		));
		// Prepaid credits keep sending going: no exceeded, and no warning.
		assert!(quota_event("org", &snap(100, 0, 100, Some(5))).is_none());
	}

	#[test]
	fn zero_monthly_credits_never_divides_by_zero() {
		assert!(quota_event("org", &snap(5, 10, 0, None)).is_none());
		assert!(matches!(
			quota_event("org", &snap(5, 0, 0, None)),
			Some(QuotaEvent::Exceeded(_))
		));
	}

	#[test]
	fn meters_only_plan_credits_on_overage_plans() {
		let s = snap(1, 1, 10, None);
		assert!(should_meter(true, &s, 3));
		assert!(!should_meter(false, &s, 3));
		assert!(!should_meter(true, &s, 0));
		let mut no_overage = s.clone();
		no_overage.overage_enabled = false;
		assert!(!should_meter(true, &no_overage, 3));
	}
}
