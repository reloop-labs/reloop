//! A port of `@reloop/db/ip-warmup` (group `sending_ips`): the default
//! warm-up schedule and its per-provider caps, the progress view the list
//! route returns, `applyWarmupReservation` and `resolveEgressDecision`.
//!
//! Copied from the admin service's `routes/sending_ips/warmup.rs` (one
//! service may not import another) and extended with the reservation logic
//! only the domain service runs. `assertCanAssignDedicatedIp` and the
//! address / hostname parsers are admin-only and not ported here.

use std::sync::LazyLock;

use chrono::{NaiveDateTime, NaiveTime};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use super::mailbox_provider::MailboxProvider;

/// `MAILBOX_PROVIDER_SHARES`, in `MAILBOX_PROVIDERS` order: share of each
/// day's dedicated volume, matching mailbox-provider scoring.
const MAILBOX_PROVIDER_SHARES: [f64; 5] = [0.4, 0.3, 0.15, 0.08, 0.07];

/// `GLOBAL_PHASES`: `[startDay, endDay, dailyCap]`.
const GLOBAL_PHASES: [(i64, i64, i64); 6] = [
	(1, 7, 200),
	(8, 14, 500),
	(15, 21, 1_000),
	(22, 28, 2_500),
	(29, 35, 5_000),
	(36, 42, 10_000),
];

const MS_PER_DAY: i64 = 86_400_000;

/// `ProviderSendCounts` (also a phase's per-provider caps). Serialized with
/// the keys in `MAILBOX_PROVIDERS` order, like `emptyProviderCounts()`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCounts {
	#[serde(default)]
	pub gmail: i64,
	#[serde(default)]
	pub microsoft: i64,
	#[serde(default)]
	pub yahoo: i64,
	#[serde(default)]
	pub apple: i64,
	#[serde(default)]
	pub other: i64,
}

impl ProviderCounts {
	fn values(&self) -> [i64; 5] {
		[
			self.gmail,
			self.microsoft,
			self.yahoo,
			self.apple,
			self.other,
		]
	}

	fn from_values(v: [i64; 5]) -> Self {
		Self {
			gmail: v[0],
			microsoft: v[1],
			yahoo: v[2],
			apple: v[3],
			other: v[4],
		}
	}

	/// `counts[provider]`.
	pub fn get(&self, provider: MailboxProvider) -> i64 {
		self.values()[provider.index()]
	}

	/// `{ ...counts, [provider]: value }`.
	pub fn with(&self, provider: MailboxProvider, value: i64) -> Self {
		let mut values = self.values();
		values[provider.index()] = value;
		Self::from_values(values)
	}

	/// `totalSentToday`.
	pub fn total(&self) -> i64 {
		self.values().iter().sum()
	}

	/// `normalizeProviderCounts`: positive numbers only, everything else
	/// (missing, negative, not a number, a null column) is 0.
	pub fn normalize(raw: Option<&Value>) -> Self {
		let read = |provider: MailboxProvider| {
			raw.and_then(|r| r.get(provider.as_str()))
				.and_then(Value::as_f64)
				.filter(|v| *v > 0.0)
				.map_or(0, |v| v as i64)
		};
		Self::from_values(MailboxProvider::ALL.map(read))
	}
}

/// `WarmupPhase`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmupPhase {
	pub start_day: i64,
	pub end_day: i64,
	pub daily_cap: i64,
	#[serde(default)]
	pub providers: ProviderCounts,
}

/// `splitProviderCaps`: largest-remainder split so provider caps always sum
/// to the daily total.
pub fn split_provider_caps(total: i64) -> ProviderCounts {
	let raw: Vec<(usize, i64, f64)> = MAILBOX_PROVIDER_SHARES
		.iter()
		.enumerate()
		.map(|(i, share)| {
			let exact = total as f64 * share;
			let floor = exact.floor();
			(i, floor as i64, exact - floor)
		})
		.collect();
	let mut caps = [0i64; 5];
	for (i, floor, _) in &raw {
		caps[*i] = *floor;
	}
	let mut leftover = total - caps.iter().sum::<i64>();
	// `Array.prototype.sort` is stable, as is `sort_by`.
	let mut by_remainder = raw;
	by_remainder.sort_by(|a, b| b.2.total_cmp(&a.2));
	for (i, _, _) in by_remainder {
		if leftover <= 0 {
			break;
		}
		caps[i] += 1;
		leftover -= 1;
	}
	ProviderCounts::from_values(caps)
}

/// `DEFAULT_WARMUP_SCHEDULE`: conservative 6-week schedule; caps are per
/// mailbox provider, not global.
#[cfg_attr(not(test), allow(dead_code))]
pub static DEFAULT_WARMUP_SCHEDULE: LazyLock<Vec<WarmupPhase>> = LazyLock::new(|| {
	GLOBAL_PHASES
		.iter()
		.map(|&(start_day, end_day, daily_cap)| WarmupPhase {
			start_day,
			end_day,
			daily_cap,
			providers: split_provider_caps(daily_cap),
		})
		.collect()
});

/// A stored `schedule` column. `None` when it is not a schedule (the TS
/// would throw reading it).
pub fn parse_schedule(raw: &Value) -> Option<Vec<WarmupPhase>> {
	serde_json::from_value(raw.clone()).ok()
}

/// `utcDayStart`.
pub fn utc_day_start(at: NaiveDateTime) -> NaiveDateTime {
	at.date().and_time(NaiveTime::MIN)
}

/// `warmupDayNumber`: day 1 is the UTC day the warm-up started.
pub fn warmup_day_number(started_at: NaiveDateTime, now: NaiveDateTime) -> i64 {
	let elapsed = (utc_day_start(now) - utc_day_start(started_at)).num_milliseconds();
	if elapsed < 0 {
		return 1;
	}
	elapsed / MS_PER_DAY + 1
}

/// `phaseForDay`.
pub fn phase_for_day(schedule: &[WarmupPhase], day: i64) -> Option<&WarmupPhase> {
	schedule
		.iter()
		.find(|entry| day >= entry.start_day && day <= entry.end_day)
}

/// `dailyCapForDay`.
pub fn daily_cap_for_day(schedule: &[WarmupPhase], day: i64) -> Option<i64> {
	phase_for_day(schedule, day).map(|entry| entry.daily_cap)
}

/// `providerCapForDay`.
pub fn provider_cap_for_day(
	schedule: &[WarmupPhase],
	day: i64,
	provider: MailboxProvider,
) -> Option<i64> {
	phase_for_day(schedule, day).map(|entry| entry.providers.get(provider))
}

/// `IpWarmupStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum WarmupStatus {
	Pending,
	Active,
	Paused,
	Completed,
	Aborted,
}

impl WarmupStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Pending => "pending",
			Self::Active => "active",
			Self::Paused => "paused",
			Self::Completed => "completed",
			Self::Aborted => "aborted",
		}
	}

	/// The `ip_warmup_status` enum, read as text.
	pub fn parse(raw: &str) -> Option<Self> {
		Some(match raw {
			"pending" => Self::Pending,
			"active" => Self::Active,
			"paused" => Self::Paused,
			"completed" => Self::Completed,
			"aborted" => Self::Aborted,
			_ => return None,
		})
	}
}

/// `IpWarmupOverflow`: where mail above the day's cap goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum WarmupOverflow {
	Shared,
	Defer,
}

impl WarmupOverflow {
	/// The `ip_warmup_overflow` enum, read as text.
	pub fn parse(raw: &str) -> Option<Self> {
		Some(match raw {
			"shared" => Self::Shared,
			"defer" => Self::Defer,
			_ => return None,
		})
	}
}

/// `WarmupSnapshot`: an `ip_warmup` row as the warm-up rules see it.
#[derive(Debug, Clone, PartialEq)]
pub struct WarmupSnapshot {
	pub status: WarmupStatus,
	pub overflow: WarmupOverflow,
	pub schedule: Vec<WarmupPhase>,
	pub started_at: Option<NaiveDateTime>,
	pub completed_at: Option<NaiveDateTime>,
	pub paused_at: Option<NaiveDateTime>,
	pub sent_today_by_provider: ProviderCounts,
	pub daily_window_start: NaiveDateTime,
}

/// `WarmupProgressProvider`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WarmupProgressProvider {
	pub provider: MailboxProvider,
	pub daily_cap: Option<i64>,
	pub sent_today: i64,
}

/// `WarmupProgressView` (timestamps are formatted by the response model).
#[derive(Debug, Clone, PartialEq)]
pub struct WarmupProgressView {
	pub status: WarmupStatus,
	pub overflow: WarmupOverflow,
	pub day: i64,
	pub daily_cap: Option<i64>,
	pub sent_today: i64,
	pub providers: Vec<WarmupProgressProvider>,
	pub started_at: Option<NaiveDateTime>,
	pub completed_at: Option<NaiveDateTime>,
	pub paused_at: Option<NaiveDateTime>,
}

/// `warmupProgressView`.
pub fn warmup_progress_view(warmup: &WarmupSnapshot, now: NaiveDateTime) -> WarmupProgressView {
	let day = warmup
		.started_at
		.map_or(0, |started| warmup_day_number(started, now));
	let schedule_day = day.max(1);
	let completed = warmup.status == WarmupStatus::Completed;
	let counts = &warmup.sent_today_by_provider;
	WarmupProgressView {
		status: warmup.status,
		overflow: warmup.overflow,
		day,
		daily_cap: if completed {
			None
		} else {
			daily_cap_for_day(&warmup.schedule, schedule_day)
		},
		sent_today: counts.total(),
		providers: MailboxProvider::ALL
			.into_iter()
			.map(|provider| WarmupProgressProvider {
				provider,
				daily_cap: if completed {
					None
				} else {
					provider_cap_for_day(&warmup.schedule, schedule_day, provider)
				},
				sent_today: counts.get(provider),
			})
			.collect(),
		started_at: warmup.started_at,
		completed_at: warmup.completed_at,
		paused_at: warmup.paused_at,
	}
}

/// `EgressPool` of `@reloop/db/ip-warmup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pool {
	Dedicated,
	Shared,
	Defer,
}

impl Pool {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Dedicated => "dedicated",
			Self::Shared => "shared",
			Self::Defer => "defer",
		}
	}
}

impl From<WarmupOverflow> for Pool {
	fn from(overflow: WarmupOverflow) -> Self {
		match overflow {
			WarmupOverflow::Shared => Self::Shared,
			WarmupOverflow::Defer => Self::Defer,
		}
	}
}

/// `WarmupReservationSkipped["reason"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
	Paused,
	Pending,
	Aborted,
	NoStart,
}

/// Which branch of `WarmupReservation` this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReservationOutcome {
	/// `ok: true`; `completed` is set once the schedule is over.
	Accepted { completed: bool },
	/// `ok: false, reason: "overflow"`.
	Overflow,
	/// `ok: false, reason: "paused" | "pending" | "aborted" | "no_start"`.
	Skipped(SkipReason),
}

/// `WarmupReservation`. Its `sentTodayByProvider` and `dailyWindowStart`
/// always equal `next`'s, so they are read from there.
#[derive(Debug, Clone, PartialEq)]
pub struct WarmupReservation {
	pub outcome: ReservationOutcome,
	pub pool: Pool,
	pub provider: MailboxProvider,
	pub day: i64,
	pub daily_cap: Option<i64>,
	pub sent_today: i64,
	pub next: WarmupSnapshot,
}

#[cfg(test)]
impl WarmupReservation {
	fn ok(&self) -> bool {
		matches!(self.outcome, ReservationOutcome::Accepted { .. })
	}
}

/// `rolledCounts`: today's counts, emptied when the daily window is from
/// an earlier UTC day.
fn rolled_counts(warmup: &WarmupSnapshot, now: NaiveDateTime) -> (ProviderCounts, NaiveDateTime) {
	let today = utc_day_start(now);
	if warmup.daily_window_start < today {
		(ProviderCounts::default(), today)
	} else {
		(warmup.sent_today_by_provider, warmup.daily_window_start)
	}
}

/// `applyWarmupReservation`: decide whether `recipient_count` sends to one
/// mailbox provider may leave the dedicated IP today. Gmail volume does not
/// consume Microsoft's cap.
pub fn apply_warmup_reservation(
	warmup: &WarmupSnapshot,
	provider: MailboxProvider,
	recipient_count: i64,
	now: NaiveDateTime,
) -> WarmupReservation {
	let n = recipient_count.max(0);
	let (counts, daily_window_start) = rolled_counts(warmup, now);
	let sent_before = counts.get(provider);

	let base_next = WarmupSnapshot {
		sent_today_by_provider: counts,
		daily_window_start,
		..warmup.clone()
	};

	let skipped = |reason: SkipReason, day: i64, daily_cap: Option<i64>| WarmupReservation {
		outcome: ReservationOutcome::Skipped(reason),
		pool: Pool::Shared,
		provider,
		day,
		daily_cap,
		sent_today: sent_before,
		next: base_next.clone(),
	};
	let first_phase_cap = || warmup.schedule.first().map(|p| p.providers.get(provider));

	if warmup.status == WarmupStatus::Completed {
		let next_counts = counts.with(provider, sent_before + n);
		return WarmupReservation {
			outcome: ReservationOutcome::Accepted { completed: true },
			pool: Pool::Dedicated,
			provider,
			day: warmup
				.started_at
				.map_or(0, |started| warmup_day_number(started, now)),
			daily_cap: None,
			sent_today: sent_before + n,
			next: WarmupSnapshot {
				sent_today_by_provider: next_counts,
				status: WarmupStatus::Completed,
				..base_next
			},
		};
	}

	if warmup.status == WarmupStatus::Paused {
		let day = warmup
			.started_at
			.map_or(0, |started| warmup_day_number(started, now));
		let cap = if warmup.started_at.is_some() {
			provider_cap_for_day(&warmup.schedule, day, provider)
		} else {
			first_phase_cap()
		};
		return skipped(SkipReason::Paused, day, cap);
	}

	if warmup.status == WarmupStatus::Aborted {
		return skipped(SkipReason::Aborted, 0, None);
	}

	let started_at = match warmup.started_at {
		Some(started_at) if warmup.status != WarmupStatus::Pending => started_at,
		started_at => {
			let reason = if started_at.is_some() {
				SkipReason::Pending
			} else {
				SkipReason::NoStart
			};
			return skipped(reason, 0, first_phase_cap());
		}
	};

	let day = warmup_day_number(started_at, now);
	let Some(daily_cap) = provider_cap_for_day(&warmup.schedule, day, provider) else {
		let next_counts = counts.with(provider, sent_before + n);
		return WarmupReservation {
			outcome: ReservationOutcome::Accepted { completed: true },
			pool: Pool::Dedicated,
			provider,
			day,
			daily_cap: None,
			sent_today: sent_before + n,
			next: WarmupSnapshot {
				status: WarmupStatus::Completed,
				completed_at: warmup.completed_at.or(Some(now)),
				sent_today_by_provider: next_counts,
				..base_next
			},
		};
	};

	if n == 0 {
		return WarmupReservation {
			outcome: ReservationOutcome::Accepted { completed: false },
			pool: Pool::Dedicated,
			provider,
			day,
			daily_cap: Some(daily_cap),
			sent_today: sent_before,
			next: WarmupSnapshot {
				status: WarmupStatus::Active,
				..base_next
			},
		};
	}

	if sent_before + n > daily_cap {
		return WarmupReservation {
			outcome: ReservationOutcome::Overflow,
			pool: warmup.overflow.into(),
			provider,
			day,
			daily_cap: Some(daily_cap),
			sent_today: sent_before,
			next: WarmupSnapshot {
				status: WarmupStatus::Active,
				..base_next
			},
		};
	}

	let next_counts = counts.with(provider, sent_before + n);
	WarmupReservation {
		outcome: ReservationOutcome::Accepted { completed: false },
		pool: Pool::Dedicated,
		provider,
		day,
		daily_cap: Some(daily_cap),
		sent_today: sent_before + n,
		next: WarmupSnapshot {
			status: WarmupStatus::Active,
			sent_today_by_provider: next_counts,
			..base_next
		},
	}
}

/// `EgressDecision["reason"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EgressReason {
	Assigned,
	Warmed,
	NoAssignment,
	IpDisabled,
	WarmupOverflow,
	WarmupPaused,
	WarmupPending,
	WarmupAborted,
}

impl EgressReason {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Assigned => "assigned",
			Self::Warmed => "warmed",
			Self::NoAssignment => "no_assignment",
			Self::IpDisabled => "ip_disabled",
			Self::WarmupOverflow => "warmup_overflow",
			Self::WarmupPaused => "warmup_paused",
			Self::WarmupPending => "warmup_pending",
			Self::WarmupAborted => "warmup_aborted",
		}
	}
}

/// `EgressDecision` (its `sentTodayByProvider` is `warmup_next`'s).
#[derive(Debug, Clone, PartialEq)]
pub struct EgressDecision {
	pub pool: Pool,
	pub provider: MailboxProvider,
	pub reason: EgressReason,
	pub day: i64,
	pub daily_cap: Option<i64>,
	pub sent_today: i64,
	pub warmup_next: Option<WarmupSnapshot>,
}

/// The organization's primary assignment as `resolveEgressDecision` sees
/// it: the IP's `status` (`active`, `disabled`, `retired`) and its warm-up.
pub struct EgressAssignment<'a> {
	pub ip_status: &'a str,
	pub warmup: Option<&'a WarmupSnapshot>,
}

/// `resolveEgressDecision`.
pub fn resolve_egress_decision(
	assignment: Option<EgressAssignment<'_>>,
	provider: MailboxProvider,
	recipient_count: i64,
	now: NaiveDateTime,
) -> EgressDecision {
	let plain = |pool: Pool, reason: EgressReason| EgressDecision {
		pool,
		provider,
		reason,
		day: 0,
		daily_cap: None,
		sent_today: 0,
		warmup_next: None,
	};
	let Some(assignment) = assignment else {
		return plain(Pool::Shared, EgressReason::NoAssignment);
	};
	if assignment.ip_status != "active" {
		return plain(Pool::Shared, EgressReason::IpDisabled);
	}
	let Some(warmup) = assignment.warmup else {
		return plain(Pool::Dedicated, EgressReason::Assigned);
	};

	let reservation = apply_warmup_reservation(warmup, provider, recipient_count, now);
	let (pool, reason) = match reservation.outcome {
		ReservationOutcome::Accepted { completed } => (
			Pool::Dedicated,
			if completed {
				EgressReason::Warmed
			} else {
				EgressReason::Assigned
			},
		),
		ReservationOutcome::Overflow => (reservation.pool, EgressReason::WarmupOverflow),
		ReservationOutcome::Skipped(SkipReason::Paused) => {
			(reservation.pool, EgressReason::WarmupPaused)
		}
		ReservationOutcome::Skipped(SkipReason::Aborted) => {
			(reservation.pool, EgressReason::WarmupAborted)
		}
		ReservationOutcome::Skipped(SkipReason::Pending | SkipReason::NoStart) => {
			(reservation.pool, EgressReason::WarmupPending)
		}
	};
	EgressDecision {
		pool,
		provider,
		reason,
		day: reservation.day,
		daily_cap: reservation.daily_cap,
		sent_today: reservation.sent_today,
		warmup_next: Some(reservation.next),
	}
}

#[cfg(test)]
mod tests {
	use chrono::{DateTime, NaiveDate};
	use serde_json::json;

	use super::*;
	use crate::routes::sending_ips::mailbox_provider::MailboxProvider::*;

	fn at(iso: &str) -> NaiveDateTime {
		DateTime::parse_from_rfc3339(iso).unwrap().naive_utc()
	}

	/// The TS test's `warmup(overrides)` base.
	fn warmup() -> WarmupSnapshot {
		let now = at("2026-09-16T10:00:00.000Z");
		WarmupSnapshot {
			status: WarmupStatus::Active,
			overflow: WarmupOverflow::Shared,
			schedule: DEFAULT_WARMUP_SCHEDULE.clone(),
			started_at: Some(now),
			completed_at: None,
			paused_at: None,
			sent_today_by_provider: ProviderCounts::default(),
			daily_window_start: utc_day_start(now),
		}
	}

	// describe("warmup schedule")
	#[test]
	fn day_1_is_the_utc_day_the_warmup_started() {
		let start = at("2026-09-01T08:00:00.000Z");
		assert_eq!(warmup_day_number(start, at("2026-09-01T23:00:00.000Z")), 1);
		assert_eq!(warmup_day_number(start, at("2026-09-02T00:00:00.000Z")), 2);
		assert_eq!(warmup_day_number(start, at("2026-10-12T12:00:00.000Z")), 42);
		assert_eq!(warmup_day_number(start, at("2026-10-13T12:00:00.000Z")), 43);
		assert_eq!(warmup_day_number(start, at("2026-08-01T12:00:00.000Z")), 1);
	}

	#[test]
	fn splits_each_days_global_total_across_mailbox_providers() {
		let schedule = &*DEFAULT_WARMUP_SCHEDULE;
		assert_eq!(daily_cap_for_day(schedule, 1), Some(200));
		assert_eq!(
			split_provider_caps(200),
			ProviderCounts {
				gmail: 80,
				microsoft: 60,
				yahoo: 30,
				apple: 16,
				other: 14
			}
		);
		assert_eq!(provider_cap_for_day(schedule, 1, Gmail), Some(80));
		assert_eq!(provider_cap_for_day(schedule, 1, Microsoft), Some(60));
		assert_eq!(provider_cap_for_day(schedule, 8, Gmail), Some(200));
		assert_eq!(provider_cap_for_day(schedule, 43, Gmail), None);

		let progress = warmup_progress_view(&warmup(), at("2026-09-16T10:00:00.000Z"));
		let cap = |p| {
			progress
				.providers
				.iter()
				.find(|x| x.provider == p)
				.unwrap()
				.daily_cap
		};
		assert_eq!(cap(Gmail), Some(80));
		assert_eq!(cap(Microsoft), Some(60));

		for total in [200, 500, 1000, 2500, 5000, 10000] {
			let caps = split_provider_caps(total);
			assert_eq!(caps.total(), total);
			for provider in MailboxProvider::ALL {
				assert!(caps.get(provider) > 0);
			}
		}
	}

	#[test]
	fn default_schedule_matches_ts_json() {
		let schedule = &*DEFAULT_WARMUP_SCHEDULE;
		assert_eq!(
			serde_json::to_value(schedule).unwrap(),
			json!([
				{ "startDay": 1, "endDay": 7, "dailyCap": 200,
					"providers": { "gmail": 80, "microsoft": 60, "yahoo": 30, "apple": 16, "other": 14 } },
				{ "startDay": 8, "endDay": 14, "dailyCap": 500,
					"providers": { "gmail": 200, "microsoft": 150, "yahoo": 75, "apple": 40, "other": 35 } },
				{ "startDay": 15, "endDay": 21, "dailyCap": 1000,
					"providers": { "gmail": 400, "microsoft": 300, "yahoo": 150, "apple": 80, "other": 70 } },
				{ "startDay": 22, "endDay": 28, "dailyCap": 2500,
					"providers": { "gmail": 1000, "microsoft": 750, "yahoo": 375, "apple": 200, "other": 175 } },
				{ "startDay": 29, "endDay": 35, "dailyCap": 5000,
					"providers": { "gmail": 2000, "microsoft": 1500, "yahoo": 750, "apple": 400, "other": 350 } },
				{ "startDay": 36, "endDay": 42, "dailyCap": 10000,
					"providers": { "gmail": 4000, "microsoft": 3000, "yahoo": 1500, "apple": 800, "other": 700 } },
			])
		);
		assert_eq!(
			parse_schedule(&serde_json::to_value(schedule).unwrap()).as_ref(),
			Some(schedule)
		);
		assert_eq!(parse_schedule(&json!("bad")), None);
		// Sums still hold for awkward totals.
		for total in [0, 1, 7, 12_345] {
			assert_eq!(split_provider_caps(total).total(), total);
		}
	}

	#[test]
	fn normalizes_stored_counts() {
		assert_eq!(
			ProviderCounts::normalize(Some(
				&json!({ "gmail": 5, "yahoo": -2, "apple": "x", "other": 2.0 })
			)),
			ProviderCounts {
				gmail: 5,
				other: 2,
				..Default::default()
			}
		);
		assert_eq!(ProviderCounts::normalize(None), ProviderCounts::default());
		assert_eq!(
			ProviderCounts::normalize(Some(&json!(null))),
			ProviderCounts::default()
		);
	}

	#[test]
	fn progress_views() {
		let started = NaiveDate::from_ymd_opt(2026, 12, 1)
			.unwrap()
			.and_hms_opt(0, 0, 0)
			.unwrap();
		let now = started + chrono::Duration::days(7);
		let base = WarmupSnapshot {
			started_at: Some(started),
			sent_today_by_provider: ProviderCounts {
				gmail: 5,
				..Default::default()
			},
			..warmup()
		};
		let active = warmup_progress_view(&base, now);
		assert_eq!(active.day, 8);
		assert_eq!(active.daily_cap, Some(500));
		assert_eq!(active.sent_today, 5);
		assert_eq!(active.providers[0].daily_cap, Some(200));
		assert_eq!(active.providers[0].sent_today, 5);

		let pending = warmup_progress_view(
			&WarmupSnapshot {
				status: WarmupStatus::Pending,
				started_at: None,
				..base.clone()
			},
			now,
		);
		assert_eq!(pending.day, 0);
		assert_eq!(pending.daily_cap, Some(200));

		let done = warmup_progress_view(
			&WarmupSnapshot {
				status: WarmupStatus::Completed,
				..base.clone()
			},
			now,
		);
		assert_eq!(done.daily_cap, None);
		assert!(done.providers.iter().all(|p| p.daily_cap.is_none()));

		let past = warmup_progress_view(&base, now + chrono::Duration::days(60));
		assert_eq!(past.daily_cap, None);
	}

	// describe("applyWarmupReservation")
	#[test]
	fn week_1_gmail_accepts_80_and_overflows_the_81st_even_if_microsoft_is_empty() {
		let now = at("2026-09-16T10:00:00.000Z");
		let mut state = warmup();
		let mut accepted = 0;
		let mut overflowed = 0;
		for _ in 0..100 {
			let decision = apply_warmup_reservation(&state, Gmail, 1, now);
			if decision.ok() {
				state = decision.next;
				accepted += 1;
			} else if decision.outcome == ReservationOutcome::Overflow {
				overflowed += 1;
				assert_eq!(decision.pool, Pool::Shared);
			}
		}
		assert_eq!(accepted, 80);
		assert_eq!(overflowed, 20);
		assert_eq!(state.sent_today_by_provider.gmail, 80);
		assert_eq!(state.sent_today_by_provider.microsoft, 0);

		let microsoft = apply_warmup_reservation(&state, Microsoft, 1, now);
		assert!(microsoft.ok());
		assert_eq!(microsoft.sent_today, 1);
		assert_eq!(microsoft.next.sent_today_by_provider.gmail, 80);
	}

	#[test]
	fn defer_overflow_is_per_provider_not_global() {
		let decision = apply_warmup_reservation(
			&WarmupSnapshot {
				overflow: WarmupOverflow::Defer,
				sent_today_by_provider: ProviderCounts {
					gmail: 80,
					..Default::default()
				},
				..warmup()
			},
			Gmail,
			1,
			at("2026-09-16T10:00:00.000Z"),
		);
		assert!(!decision.ok());
		assert_eq!(decision.outcome, ReservationOutcome::Overflow);
		assert_eq!(decision.pool, Pool::Defer);
		assert_eq!(decision.provider, Gmail);
	}

	#[test]
	fn rolls_every_provider_bucket_at_utc_midnight() {
		let now = at("2026-09-16T10:00:00.000Z");
		let decision = apply_warmup_reservation(
			&WarmupSnapshot {
				sent_today_by_provider: ProviderCounts {
					gmail: 80,
					..Default::default()
				},
				daily_window_start: utc_day_start(at("2026-09-15T10:00:00.000Z")),
				..warmup()
			},
			Gmail,
			1,
			now,
		);
		assert!(decision.ok());
		assert_eq!(decision.sent_today, 1);
		assert_eq!(decision.next.sent_today_by_provider.gmail, 1);
		assert_eq!(decision.next.daily_window_start, utc_day_start(now));
	}

	#[test]
	fn marks_warmup_complete_after_day_42_for_every_provider() {
		let now = at("2026-09-16T10:00:00.000Z");
		let decision = apply_warmup_reservation(
			&WarmupSnapshot {
				started_at: Some(at("2026-08-04T10:00:00.000Z")),
				..warmup()
			},
			Yahoo,
			5,
			now,
		);
		assert_eq!(
			decision.outcome,
			ReservationOutcome::Accepted { completed: true }
		);
		assert_eq!(decision.daily_cap, None);
		assert_eq!(decision.next.status, WarmupStatus::Completed);
		assert_eq!(decision.next.completed_at, Some(now));
		assert_eq!(decision.next.sent_today_by_provider.yahoo, 5);
	}

	#[test]
	fn paused_warmup_never_consumes_a_provider_bucket() {
		let decision = apply_warmup_reservation(
			&WarmupSnapshot {
				status: WarmupStatus::Paused,
				..warmup()
			},
			Gmail,
			1,
			at("2026-09-16T10:00:00.000Z"),
		);
		assert!(!decision.ok());
		assert_eq!(
			decision.outcome,
			ReservationOutcome::Skipped(SkipReason::Paused)
		);
		assert_eq!(decision.pool, Pool::Shared);
		assert_eq!(decision.next.sent_today_by_provider.gmail, 0);
		assert_eq!(decision.day, 1);
		assert_eq!(decision.daily_cap, Some(80));
	}

	#[test]
	fn skipped_branches_report_like_ts() {
		let now = at("2026-09-16T10:00:00.000Z");
		let aborted = apply_warmup_reservation(
			&WarmupSnapshot {
				status: WarmupStatus::Aborted,
				..warmup()
			},
			Gmail,
			1,
			now,
		);
		assert_eq!(
			(aborted.outcome, aborted.day, aborted.daily_cap),
			(ReservationOutcome::Skipped(SkipReason::Aborted), 0, None)
		);
		let pending = apply_warmup_reservation(
			&WarmupSnapshot {
				status: WarmupStatus::Pending,
				..warmup()
			},
			Microsoft,
			1,
			now,
		);
		assert_eq!(
			(pending.outcome, pending.day, pending.daily_cap),
			(
				ReservationOutcome::Skipped(SkipReason::Pending),
				0,
				Some(60)
			)
		);
		let no_start = apply_warmup_reservation(
			&WarmupSnapshot {
				started_at: None,
				..warmup()
			},
			Gmail,
			1,
			now,
		);
		assert_eq!(
			no_start.outcome,
			ReservationOutcome::Skipped(SkipReason::NoStart)
		);
		let paused_no_start = apply_warmup_reservation(
			&WarmupSnapshot {
				status: WarmupStatus::Paused,
				started_at: None,
				..warmup()
			},
			Apple,
			1,
			now,
		);
		assert_eq!(
			(paused_no_start.day, paused_no_start.daily_cap),
			(0, Some(16))
		);
		let zero = apply_warmup_reservation(&warmup(), Gmail, -3, now);
		assert_eq!(
			(zero.outcome, zero.sent_today, zero.daily_cap),
			(
				ReservationOutcome::Accepted { completed: false },
				0,
				Some(80)
			)
		);
		let completed = apply_warmup_reservation(
			&WarmupSnapshot {
				status: WarmupStatus::Completed,
				started_at: None,
				..warmup()
			},
			Other,
			3,
			now,
		);
		assert_eq!(
			(
				completed.day,
				completed.sent_today,
				completed.next.completed_at
			),
			(0, 3, None)
		);
	}

	// describe("resolveEgressDecision")
	#[test]
	fn orgs_without_an_assignment_stay_on_the_shared_pool() {
		let d = resolve_egress_decision(None, Gmail, 1, at("2026-09-16T10:00:00.000Z"));
		assert_eq!(
			(d.pool, d.reason, d.provider),
			(Pool::Shared, EgressReason::NoAssignment, Gmail)
		);
	}

	#[test]
	fn a_warmed_dedicated_ip_stays_dedicated_with_no_daily_cap() {
		let warm = WarmupSnapshot {
			status: WarmupStatus::Completed,
			..warmup()
		};
		let d = resolve_egress_decision(
			Some(EgressAssignment {
				ip_status: "active",
				warmup: Some(&warm),
			}),
			Microsoft,
			50,
			at("2026-09-16T10:00:00.000Z"),
		);
		assert_eq!(d.pool, Pool::Dedicated);
		assert_eq!(d.reason, EgressReason::Warmed);
		assert_eq!(d.daily_cap, None);
		assert_eq!(d.provider, Microsoft);
	}

	#[test]
	fn a_disabled_dedicated_ip_falls_back_to_shared() {
		let w = warmup();
		let d = resolve_egress_decision(
			Some(EgressAssignment {
				ip_status: "disabled",
				warmup: Some(&w),
			}),
			Gmail,
			1,
			at("2026-09-16T10:00:00.000Z"),
		);
		assert_eq!(d.reason, EgressReason::IpDisabled);
		assert_eq!(d.pool, Pool::Shared);
		assert_eq!(d.warmup_next, None);
	}

	#[test]
	fn decision_reasons_cover_every_branch() {
		let now = at("2026-09-16T10:00:00.000Z");
		let no_warmup = resolve_egress_decision(
			Some(EgressAssignment {
				ip_status: "active",
				warmup: None,
			}),
			Gmail,
			1,
			now,
		);
		assert_eq!(
			(no_warmup.pool, no_warmup.reason),
			(Pool::Dedicated, EgressReason::Assigned)
		);
		let reason = |w: WarmupSnapshot| {
			let d = resolve_egress_decision(
				Some(EgressAssignment {
					ip_status: "active",
					warmup: Some(&w),
				}),
				Gmail,
				1,
				now,
			);
			(d.pool, d.reason)
		};
		assert_eq!(reason(warmup()), (Pool::Dedicated, EgressReason::Assigned));
		assert_eq!(
			reason(WarmupSnapshot {
				status: WarmupStatus::Paused,
				..warmup()
			}),
			(Pool::Shared, EgressReason::WarmupPaused)
		);
		assert_eq!(
			reason(WarmupSnapshot {
				status: WarmupStatus::Aborted,
				..warmup()
			}),
			(Pool::Shared, EgressReason::WarmupAborted)
		);
		assert_eq!(
			reason(WarmupSnapshot {
				started_at: None,
				..warmup()
			}),
			(Pool::Shared, EgressReason::WarmupPending)
		);
		assert_eq!(
			reason(WarmupSnapshot {
				overflow: WarmupOverflow::Defer,
				sent_today_by_provider: ProviderCounts {
					gmail: 80,
					..Default::default()
				},
				..warmup()
			}),
			(Pool::Defer, EgressReason::WarmupOverflow)
		);
	}
}
