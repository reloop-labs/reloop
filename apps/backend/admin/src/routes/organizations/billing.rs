//! Admin-only plan and domain rules: `planRank` from
//! `convert-plan.controllers.ts` and the new-domain daily cap from
//! `@reloop/db`'s `domain-age-cap.ts`. The rules other services share
//! (period dates, prepaid credits, the inbox cap) come from
//! `reloop_service::billing` and `reloop_service::org_plan`.

use chrono::NaiveDateTime;
use reloop_service::pricing::PlanId;

/// One day in milliseconds.
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// `planRank` in `convert-plan.controllers.ts`, doubled so Pay as you go
/// (between Free and Pro) stays an integer.
pub fn plan_rank(plan: PlanId) -> u8 {
	match plan {
		PlanId::Free => 0,
		PlanId::Payg => 1,
		PlanId::Individual => 2,
		PlanId::Startup => 4,
		PlanId::Enterprise => 6,
	}
}

/// `isHigherOrEqual(a, b)`.
pub fn is_higher_or_equal(a: PlanId, b: PlanId) -> bool {
	plan_rank(a) >= plan_rank(b)
}

/// `getDomainAgeDays`: whole days from `created_at` to `now`, 0 if in the
/// future.
pub fn domain_age_days(created_at: NaiveDateTime, now: NaiveDateTime) -> i64 {
	let ms = (now - created_at).num_milliseconds();
	if ms <= 0 { 0 } else { ms / DAY_MS }
}

/// `getDomainInitialDailyCap`: the age band's cap, `None` (dynamic) after
/// 30 days.
pub fn domain_initial_daily_cap(age_days: i64) -> Option<i64> {
	match age_days {
		i64::MIN..=1 => Some(20),
		2..=3 => Some(50),
		4..=7 => Some(100),
		8..=14 => Some(250),
		15..=30 => Some(500),
		_ => None,
	}
}

/// `resolveEffectiveDailyCap`: an override only ever raises the band's cap;
/// once the band is dynamic there is no cap.
pub fn resolve_effective_daily_cap(age_cap: Option<i64>, override_cap: Option<i64>) -> Option<i64> {
	let age_cap = age_cap?;
	Some(override_cap.map_or(age_cap, |o| o.max(age_cap)))
}

#[cfg(test)]
mod tests {
	use chrono::DateTime;

	use super::*;

	fn at(s: &str) -> NaiveDateTime {
		DateTime::parse_from_rfc3339(s).unwrap().naive_utc()
	}

	#[test]
	fn plans_rank_like_convert_plan() {
		use PlanId::*;
		assert!(is_higher_or_equal(Individual, Individual));
		assert!(is_higher_or_equal(Startup, Individual));
		assert!(is_higher_or_equal(Enterprise, Startup));
		assert!(!is_higher_or_equal(Payg, Individual));
		assert!(!is_higher_or_equal(Free, Payg));
		assert!(is_higher_or_equal(Payg, Free));
	}

	#[test]
	fn domain_age_bands() {
		let now = at("2026-06-30T12:00:00Z");
		assert_eq!(domain_age_days(at("2026-07-01T00:00:00Z"), now), 0);
		assert_eq!(domain_age_days(at("2026-06-29T12:00:00.001Z"), now), 0);
		assert_eq!(domain_age_days(at("2026-06-29T12:00:00Z"), now), 1);
		assert_eq!(domain_age_days(at("2026-05-01T12:00:00Z"), now), 60);
		assert_eq!(domain_initial_daily_cap(0), Some(20));
		assert_eq!(domain_initial_daily_cap(1), Some(20));
		assert_eq!(domain_initial_daily_cap(3), Some(50));
		assert_eq!(domain_initial_daily_cap(7), Some(100));
		assert_eq!(domain_initial_daily_cap(14), Some(250));
		assert_eq!(domain_initial_daily_cap(30), Some(500));
		assert_eq!(domain_initial_daily_cap(31), None);
		assert_eq!(resolve_effective_daily_cap(Some(50), None), Some(50));
		assert_eq!(
			resolve_effective_daily_cap(Some(50), Some(1_000)),
			Some(1_000)
		);
		assert_eq!(resolve_effective_daily_cap(Some(500), Some(100)), Some(500));
		assert_eq!(resolve_effective_daily_cap(None, Some(100)), None);
	}
}
