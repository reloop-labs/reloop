//! Pure sending-IP rules from `@reloop/db/ip-warmup` and
//! `@reloop/db/sending-ip`: the default warm-up schedule, progress views,
//! the assignment check, admin warm-up actions, address / hostname parsing
//! and the owner's support message.

use std::{net::IpAddr, sync::LazyLock};

use chrono::{NaiveDateTime, NaiveTime};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

/// `MAILBOX_PROVIDERS`, in display order.
pub const MAILBOX_PROVIDERS: [&str; 5] = ["gmail", "microsoft", "yahoo", "apple", "other"];

/// `MAILBOX_PROVIDER_SHARES`: share of each day's dedicated volume.
const PROVIDER_SHARES: [f64; 5] = [0.4, 0.3, 0.15, 0.08, 0.07];

/// `[startDay, endDay, dailyCap]` of the conservative 6-week schedule.
const GLOBAL_PHASES: [(i64, i64, i64); 6] = [
	(1, 7, 200),
	(8, 14, 500),
	(15, 21, 1_000),
	(22, 28, 2_500),
	(29, 35, 5_000),
	(36, 42, 10_000),
];

const MS_PER_DAY: i64 = 86_400_000;

/// `ProviderSendCounts`.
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

	pub fn total(&self) -> i64 {
		self.values().iter().sum()
	}

	/// `normalizeProviderCounts`: positive numbers only, everything else 0.
	pub fn normalize(raw: Option<&Value>) -> Self {
		let read = |provider: &str| {
			raw.and_then(|r| r.get(provider))
				.and_then(Value::as_f64)
				.filter(|v| *v > 0.0)
				.map_or(0, |v| v as i64)
		};
		Self::from_values(MAILBOX_PROVIDERS.map(read))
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
	let raw: Vec<(usize, i64, f64)> = PROVIDER_SHARES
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

/// `DEFAULT_WARMUP_SCHEDULE`.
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

/// A stored `schedule` column; an unreadable one is an empty schedule.
pub fn parse_schedule(raw: &Value) -> Vec<WarmupPhase> {
	serde_json::from_value(raw.clone()).unwrap_or_default()
}

fn utc_day_start(at: NaiveDateTime) -> NaiveDateTime {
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
		.find(|p| day >= p.start_day && day <= p.end_day)
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderProgress {
	/// `gmail`, `microsoft`, `yahoo`, `apple` or `other`.
	pub provider: &'static str,
	pub daily_cap: Option<i64>,
	pub sent_today: i64,
}

/// A warm-up row as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct WarmupState {
	pub status: String,
	pub overflow: String,
	pub schedule: Vec<WarmupPhase>,
	pub started_at: Option<NaiveDateTime>,
	pub completed_at: Option<NaiveDateTime>,
	pub paused_at: Option<NaiveDateTime>,
	pub sent_today: ProviderCounts,
}

/// `warmupProgressView` (without the id).
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
	pub day: i64,
	pub daily_cap: Option<i64>,
	pub sent_today: i64,
	pub providers: Vec<ProviderProgress>,
}

/// `warmupProgressView`.
pub fn progress(warmup: &WarmupState, now: NaiveDateTime) -> Progress {
	let day = warmup
		.started_at
		.map_or(0, |started| warmup_day_number(started, now));
	let phase = (warmup.status != "completed")
		.then(|| phase_for_day(&warmup.schedule, day.max(1)))
		.flatten();
	let caps = phase.map(|p| p.providers.values());
	let sent = warmup.sent_today.values();
	Progress {
		day,
		daily_cap: phase.map(|p| p.daily_cap),
		sent_today: warmup.sent_today.total(),
		providers: MAILBOX_PROVIDERS
			.iter()
			.enumerate()
			.map(|(i, provider)| ProviderProgress {
				provider,
				daily_cap: caps.map(|c| c[i]),
				sent_today: sent[i],
			})
			.collect(),
	}
}

/// Why an assignment is refused (`AssignCheck` codes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignRefusal {
	IpNotFound,
	OrgNotFound,
	NotDedicated,
	NotActive,
	AlreadyAssigned,
	Entitlement,
}

/// `assertCanAssignDedicatedIp`. `ip` is `(kind, status)`; `None` for an
/// unlimited entitlement (self-hosted).
pub fn can_assign(
	ip: Option<(&str, &str)>,
	already_assigned: bool,
	org_exists: bool,
	dedicated_ip_count: Option<i64>,
	current_org_ip_count: i64,
) -> Result<(), AssignRefusal> {
	let Some((kind, status)) = ip else {
		return Err(AssignRefusal::IpNotFound);
	};
	if !org_exists {
		return Err(AssignRefusal::OrgNotFound);
	}
	if kind != "dedicated" {
		return Err(AssignRefusal::NotDedicated);
	}
	if status != "active" {
		return Err(AssignRefusal::NotActive);
	}
	if already_assigned {
		return Err(AssignRefusal::AlreadyAssigned);
	}
	if dedicated_ip_count.is_some_and(|max| current_org_ip_count >= max) {
		return Err(AssignRefusal::Entitlement);
	}
	Ok(())
}

/// An admin warm-up action (`WarmupAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum WarmupAction {
	Pause,
	Resume,
	Complete,
	Restart,
}

impl WarmupAction {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Pause => "pause",
			Self::Resume => "resume",
			Self::Complete => "complete",
			Self::Restart => "restart",
		}
	}
}

/// The warm-up columns after an action. `reset_counts` also clears today's
/// per-provider counts and restarts the daily window at `now`.
#[derive(Debug, Clone, PartialEq)]
pub struct WarmupChange {
	pub status: &'static str,
	pub started_at: Option<NaiveDateTime>,
	pub completed_at: Option<NaiveDateTime>,
	pub paused_at: Option<NaiveDateTime>,
	pub reset_counts: bool,
}

/// `setWarmupAction`'s state machine; `None` is `invalid_action`.
pub fn apply_action(
	status: &str,
	started_at: Option<NaiveDateTime>,
	completed_at: Option<NaiveDateTime>,
	paused_at: Option<NaiveDateTime>,
	action: WarmupAction,
	now: NaiveDateTime,
) -> Option<WarmupChange> {
	let keep = |status| WarmupChange {
		status,
		started_at,
		completed_at,
		paused_at,
		reset_counts: false,
	};
	match action {
		WarmupAction::Pause if matches!(status, "active" | "pending") => Some(WarmupChange {
			paused_at: Some(now),
			..keep("paused")
		}),
		WarmupAction::Resume if matches!(status, "paused" | "pending") => Some(WarmupChange {
			paused_at: None,
			started_at: started_at.or(Some(now)),
			..keep("active")
		}),
		WarmupAction::Complete if status != "aborted" => Some(WarmupChange {
			completed_at: Some(now),
			started_at: started_at.or(Some(now)),
			..keep("completed")
		}),
		WarmupAction::Restart => Some(WarmupChange {
			status: "active",
			started_at: Some(now),
			completed_at: None,
			paused_at: None,
			reset_counts: true,
		}),
		_ => None,
	}
}

/// `parseSendingIpAddress`: a trimmed IPv4 or IPv6 address (IPv6
/// lowercased, as stored).
pub fn parse_address(raw: &str) -> Option<String> {
	let address = raw.trim();
	match address.parse::<IpAddr>().ok()? {
		IpAddr::V4(_) => Some(address.to_string()),
		IpAddr::V6(_) => Some(address.to_lowercase()),
	}
}

static HOSTNAME: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"^[a-z0-9]([a-z0-9.-]*[a-z0-9])?$").expect("hostname pattern compiles")
});

/// `parseSendingHostname`: the PTR / EHLO name, trimmed and lowercased.
pub fn parse_hostname(raw: &str) -> Option<String> {
	let hostname = raw.trim().to_lowercase();
	if hostname.is_empty() || hostname.chars().count() > 255 || !HOSTNAME.is_match(&hostname) {
		return None;
	}
	Some(hostname)
}

/// What the owner is told about their dedicated IP (`DedicatedIpNotice`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeWarmup {
	pub day: i64,
	pub total_days: i64,
	pub overflow: String,
}

pub struct Notice<'a> {
	pub owner_name: Option<&'a str>,
	pub organization_name: &'a str,
	pub address: &'a str,
	pub hostname: &'a str,
	pub warmup: Option<&'a NoticeWarmup>,
}

/// `dedicatedIpSupportMessage`.
pub fn support_message(notice: &Notice<'_>) -> String {
	let first_name = notice
		.owner_name
		.and_then(|n| n.split(' ').next())
		.filter(|n| !n.is_empty())
		.unwrap_or("there");
	let org = notice.organization_name;
	let mut paragraphs = vec![
		format!(
			"Hi {first_name}, {org} now has its own dedicated sending IP: {} ({}).",
			notice.address, notice.hostname
		),
		format!(
			"From now on, all email from {org} is sent through this IP, so your sender reputation is yours alone."
		),
	];
	if let Some(warmup) = notice.warmup {
		let overflow = if warmup.overflow == "shared" {
			"Anything above the day's limit goes through our shared pool, so nothing is delayed."
		} else {
			"Anything above the day's limit is queued and sent as capacity frees up."
		};
		paragraphs.push(format!(
			"We're warming it up over {} days (today is day {}) so inbox providers learn to trust it. {overflow}",
			warmup.total_days,
			warmup.day.max(1)
		));
	}
	paragraphs.push("There's nothing you need to do. Reply here if you have any questions.".into());
	paragraphs.join("\n\n")
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;
	use serde_json::json;

	use super::*;

	fn at(day: u32, hour: u32) -> NaiveDateTime {
		NaiveDate::from_ymd_opt(2026, 12, day)
			.unwrap()
			.and_hms_opt(hour, 0, 0)
			.unwrap()
	}

	#[test]
	fn provider_caps_sum_to_the_daily_total() {
		for total in [0, 1, 7, 200, 500, 1_000, 2_500, 5_000, 10_000, 12_345] {
			assert_eq!(split_provider_caps(total).total(), total, "{total}");
		}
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
	}

	#[test]
	fn default_schedule_matches_ts_json() {
		let schedule = &*DEFAULT_WARMUP_SCHEDULE;
		assert_eq!(schedule.len(), 6);
		assert_eq!(
			serde_json::to_value(&schedule[0]).unwrap(),
			json!({
				"startDay": 1, "endDay": 7, "dailyCap": 200,
				"providers": { "gmail": 80, "microsoft": 60, "yahoo": 30, "apple": 16, "other": 14 }
			})
		);
		assert_eq!(schedule.iter().map(|p| p.end_day).max(), Some(42));
		assert_eq!(parse_schedule(&json!("bad")), Vec::new());
		assert_eq!(
			parse_schedule(&serde_json::to_value(schedule).unwrap()),
			*schedule
		);
	}

	#[test]
	fn day_numbers_count_utc_days() {
		assert_eq!(warmup_day_number(at(1, 23), at(1, 23)), 1);
		assert_eq!(warmup_day_number(at(1, 23), at(2, 0)), 2);
		assert_eq!(warmup_day_number(at(1, 0), at(8, 12)), 8);
		assert_eq!(warmup_day_number(at(5, 0), at(1, 0)), 1);
	}

	fn state(status: &str, started_at: Option<NaiveDateTime>) -> WarmupState {
		WarmupState {
			status: status.into(),
			overflow: "shared".into(),
			schedule: DEFAULT_WARMUP_SCHEDULE.clone(),
			started_at,
			completed_at: None,
			paused_at: None,
			sent_today: ProviderCounts::normalize(Some(
				&json!({ "gmail": 5, "yahoo": -2, "apple": "x" }),
			)),
		}
	}

	#[test]
	fn progress_views() {
		let active = progress(&state("active", Some(at(1, 0))), at(8, 0));
		assert_eq!(active.day, 8);
		assert_eq!(active.daily_cap, Some(500));
		assert_eq!(active.sent_today, 5);
		assert_eq!(active.providers[0].provider, "gmail");
		assert_eq!(active.providers[0].daily_cap, Some(200));
		assert_eq!(active.providers[0].sent_today, 5);
		assert_eq!(active.providers[2].sent_today, 0);

		let pending = progress(&state("pending", None), at(8, 0));
		assert_eq!(pending.day, 0);
		assert_eq!(pending.daily_cap, Some(200));

		let done = progress(&state("completed", Some(at(1, 0))), at(8, 0));
		assert_eq!(done.daily_cap, None);
		assert!(done.providers.iter().all(|p| p.daily_cap.is_none()));

		let past = progress(
			&state("active", Some(at(1, 0))),
			at(31, 0) + chrono::Duration::days(30),
		);
		assert_eq!(past.daily_cap, None);
	}

	#[test]
	fn assignment_checks_in_ts_order() {
		let ok = Some(("dedicated", "active"));
		assert_eq!(
			can_assign(None, true, false, Some(0), 9),
			Err(AssignRefusal::IpNotFound)
		);
		assert_eq!(
			can_assign(ok, false, false, Some(1), 0),
			Err(AssignRefusal::OrgNotFound)
		);
		assert_eq!(
			can_assign(Some(("shared", "active")), false, true, Some(1), 0),
			Err(AssignRefusal::NotDedicated)
		);
		assert_eq!(
			can_assign(Some(("dedicated", "retired")), false, true, Some(1), 0),
			Err(AssignRefusal::NotActive)
		);
		assert_eq!(
			can_assign(ok, true, true, Some(1), 0),
			Err(AssignRefusal::AlreadyAssigned)
		);
		assert_eq!(
			can_assign(ok, false, true, Some(1), 1),
			Err(AssignRefusal::Entitlement)
		);
		assert_eq!(
			can_assign(ok, false, true, Some(0), 0),
			Err(AssignRefusal::Entitlement)
		);
		assert_eq!(can_assign(ok, false, true, Some(2), 1), Ok(()));
		assert_eq!(can_assign(ok, false, true, None, 50), Ok(()));
	}

	#[test]
	fn warmup_actions() {
		let now = at(10, 0);
		let started = Some(at(1, 0));
		let pause = apply_action("active", started, None, None, WarmupAction::Pause, now).unwrap();
		assert_eq!((pause.status, pause.paused_at), ("paused", Some(now)));
		assert!(apply_action("paused", started, None, None, WarmupAction::Pause, now).is_none());

		let resume = apply_action("pending", None, None, None, WarmupAction::Resume, now).unwrap();
		assert_eq!((resume.status, resume.started_at), ("active", Some(now)));
		assert!(apply_action("active", started, None, None, WarmupAction::Resume, now).is_none());

		let complete = apply_action(
			"paused",
			started,
			None,
			Some(now),
			WarmupAction::Complete,
			now,
		)
		.unwrap();
		assert_eq!(complete.status, "completed");
		assert_eq!(complete.started_at, started);
		assert_eq!(complete.completed_at, Some(now));
		assert!(
			apply_action("aborted", started, None, None, WarmupAction::Complete, now).is_none()
		);

		let restart = apply_action(
			"aborted",
			started,
			Some(now),
			Some(now),
			WarmupAction::Restart,
			now,
		)
		.unwrap();
		assert_eq!(
			restart,
			WarmupChange {
				status: "active",
				started_at: Some(now),
				completed_at: None,
				paused_at: None,
				reset_counts: true
			}
		);
	}

	#[test]
	fn parses_addresses_and_hostnames() {
		assert_eq!(
			parse_address(" 203.0.113.7 ").as_deref(),
			Some("203.0.113.7")
		);
		assert_eq!(parse_address("2001:DB8::1").as_deref(), Some("2001:db8::1"));
		assert_eq!(parse_address("203.0.113"), None);
		assert_eq!(parse_address("mta1.reloop.sh"), None);
		assert_eq!(
			parse_hostname(" MTA1.Reloop.sh ").as_deref(),
			Some("mta1.reloop.sh")
		);
		assert_eq!(parse_hostname("a"), Some("a".into()));
		assert_eq!(parse_hostname("-bad.example"), None);
		assert_eq!(parse_hostname("bad host"), None);
		assert_eq!(parse_hostname(""), None);
	}

	#[test]
	fn support_message_text() {
		let warmup = NoticeWarmup {
			day: 0,
			total_days: 42,
			overflow: "defer".into(),
		};
		let text = support_message(&Notice {
			owner_name: Some("Ada Lovelace"),
			organization_name: "Acme",
			address: "203.0.113.7",
			hostname: "mta1.reloop.sh",
			warmup: Some(&warmup),
		});
		assert_eq!(
			text,
			"Hi Ada, Acme now has its own dedicated sending IP: 203.0.113.7 (mta1.reloop.sh).\n\n\
			From now on, all email from Acme is sent through this IP, so your sender reputation is yours alone.\n\n\
			We're warming it up over 42 days (today is day 1) so inbox providers learn to trust it. Anything above the day's limit is queued and sent as capacity frees up.\n\n\
			There's nothing you need to do. Reply here if you have any questions."
		);
		let plain = support_message(&Notice {
			owner_name: None,
			organization_name: "Acme",
			address: "a",
			hostname: "h",
			warmup: None,
		});
		assert!(plain.starts_with("Hi there, "));
		assert_eq!(plain.matches("\n\n").count(), 2);
	}
}
