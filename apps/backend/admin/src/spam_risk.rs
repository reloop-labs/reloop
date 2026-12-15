//! Organization spam-risk scoring (`lib/spam-risk.ts`; tests from
//! `test/spam-risk.test.ts`). Pure: the spam routes fetch the facts (org
//! age, 7-day send stats, reputation blocks, domain signals) and this turns
//! them into a 0-100 score, a level matching `suspectSeverity`, and the
//! signals that produced it, so an admin can see why before blocking.

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// `RiskLevel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
	Low,
	Medium,
	High,
	Critical,
}

impl RiskLevel {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Low => "low",
			Self::Medium => "medium",
			Self::High => "high",
			Self::Critical => "critical",
		}
	}
}

/// One reason a score went up. Domain signals carry the domain that
/// produced them once merged into an organization's list; a domain's own
/// signal list leaves it out.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct RiskSignal {
	pub id: String,
	pub points: i64,
	pub detail: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub domain: Option<String>,
}

impl RiskSignal {
	pub fn new(id: &str, points: i64, detail: impl Into<String>) -> Self {
		Self {
			id: id.to_string(),
			points,
			detail: detail.into(),
			domain: None,
		}
	}
}

/// A domain and its own risk signals (`scoreDomainRisk`).
#[derive(Debug, Clone, PartialEq)]
pub struct DomainSignals {
	pub domain: String,
	pub signals: Vec<RiskSignal>,
}

/// `OrgRiskFacts`. Counts are over `email_log` for the last 7 days, except
/// `sent_24h` (spike detection against the 7-day average).
#[derive(Debug, Clone, PartialEq)]
pub struct OrgRiskFacts {
	pub created_at: NaiveDateTime,
	pub is_suspect: bool,
	pub sent_7d: i64,
	pub bounced_7d: i64,
	pub complaints_7d: i64,
	pub sent_24h: i64,
	pub active_sending_block: bool,
	pub past_sending_blocks: i64,
	pub domains_added_24h: i64,
	pub domains: Vec<DomainSignals>,
}

/// `OrgRisk`.
#[derive(Debug, Clone, PartialEq)]
pub struct OrgRisk {
	pub score: i64,
	pub level: RiskLevel,
	pub signals: Vec<RiskSignal>,
}

/// Below this volume a single bounce swings the rate too far to score.
pub const MIN_SENT_FOR_RATES: i64 = 20;

/// `riskLevel`.
pub fn risk_level(score: i64) -> RiskLevel {
	if score >= 70 {
		RiskLevel::Critical
	} else if score >= 45 {
		RiskLevel::High
	} else if score >= 20 {
		RiskLevel::Medium
	} else {
		RiskLevel::Low
	}
}

fn pct(rate: f64) -> String {
	format!("{:.2}%", rate * 100.0)
}

/// `scoreOrgRisk`.
pub fn score_org_risk(facts: &OrgRiskFacts, now: NaiveDateTime) -> OrgRisk {
	let mut signals: Vec<RiskSignal> = Vec::new();
	let mut add = |id: &str, points: i64, detail: String| {
		signals.push(RiskSignal::new(id, points, detail));
	};

	let age_hours = (now - facts.created_at).num_milliseconds() as f64 / 3_600_000.0;
	if age_hours < 24.0 {
		add(
			"org_age_lt_24h",
			10,
			"Organization created in the last 24h".into(),
		);
	} else if age_hours < 24.0 * 7.0 {
		add("org_age_lt_7d", 5, "Organization created this week".into());
	}

	if facts.active_sending_block {
		add(
			"active_sending_block",
			30,
			"Sending is paused by the reputation guard right now".into(),
		);
	}
	if facts.past_sending_blocks > 0 {
		add(
			"past_sending_blocks",
			(facts.past_sending_blocks * 10).min(20),
			format!("{} earlier reputation block(s)", facts.past_sending_blocks),
		);
	}

	if facts.sent_7d >= MIN_SENT_FOR_RATES {
		let sent = facts.sent_7d as f64;
		let complaint_rate = facts.complaints_7d as f64 / sent;
		let bounce_rate = facts.bounced_7d as f64 / sent;
		if complaint_rate >= 0.003 {
			add(
				"complaint_rate_high",
				30,
				format!("Complaint rate {} (block ≥ 0.30%)", pct(complaint_rate)),
			);
		} else if complaint_rate >= 0.001 {
			add(
				"complaint_rate_warn",
				15,
				format!("Complaint rate {} (warn ≥ 0.10%)", pct(complaint_rate)),
			);
		}
		if bounce_rate >= 0.05 {
			add(
				"bounce_rate_high",
				20,
				format!("Bounce rate {} (block ≥ 5%)", pct(bounce_rate)),
			);
		} else if bounce_rate >= 0.03 {
			add(
				"bounce_rate_warn",
				10,
				format!("Bounce rate {} (warn ≥ 3%)", pct(bounce_rate)),
			);
		}
	}

	// Spike: today is 5x the trailing daily average, at meaningful volume.
	let prior_daily_avg = (facts.sent_7d - facts.sent_24h).max(0) as f64 / 6.0;
	if facts.sent_24h >= 500 && facts.sent_24h as f64 > prior_daily_avg.max(1.0) * 5.0 {
		add(
			"volume_spike",
			10,
			format!(
				"{} sends in 24h vs ~{}/day before",
				facts.sent_24h,
				prior_daily_avg.round() as i64
			),
		);
	}

	if facts.domains_added_24h >= 5 {
		add(
			"domain_churn",
			15,
			format!("{} domains added in 24h", facts.domains_added_24h),
		);
	}

	// Per-domain signals: count each signal type once (worst domain), so ten
	// fresh domains don't drown every other signal. First-seen order, as the
	// TS `Map` kept it.
	let mut worst_by_type: Vec<RiskSignal> = Vec::new();
	for domain in &facts.domains {
		for signal in &domain.signals {
			let candidate = RiskSignal {
				domain: Some(domain.domain.clone()),
				..signal.clone()
			};
			match worst_by_type.iter_mut().find(|s| s.id == signal.id) {
				Some(previous) if signal.points > previous.points => *previous = candidate,
				Some(_) => {}
				None => worst_by_type.push(candidate),
			}
		}
	}
	signals.extend(worst_by_type);

	if facts.is_suspect {
		signals.push(RiskSignal::new(
			"already_suspect",
			10,
			"Already flagged as suspect",
		));
	}

	// Stable, like `Array.prototype.sort`.
	signals.sort_by_key(|s| std::cmp::Reverse(s.points));
	let score = signals.iter().map(|s| s.points).sum::<i64>().min(100);
	OrgRisk {
		score,
		level: risk_level(score),
		signals,
	}
}

#[cfg(test)]
mod tests {
	use chrono::{Duration, NaiveDate};

	use super::*;

	fn now() -> NaiveDateTime {
		NaiveDate::from_ymd_opt(2026, 10, 16)
			.unwrap()
			.and_hms_opt(12, 0, 0)
			.unwrap()
	}

	fn hours_ago(n: i64) -> NaiveDateTime {
		now() - Duration::hours(n)
	}

	fn facts() -> OrgRiskFacts {
		OrgRiskFacts {
			created_at: hours_ago(24 * 365),
			is_suspect: false,
			sent_7d: 0,
			bounced_7d: 0,
			complaints_7d: 0,
			sent_24h: 0,
			active_sending_block: false,
			past_sending_blocks: 0,
			domains_added_24h: 0,
			domains: Vec::new(),
		}
	}

	fn ids(risk: &OrgRisk) -> Vec<&str> {
		risk.signals.iter().map(|s| s.id.as_str()).collect()
	}

	#[test]
	fn an_established_clean_sender_is_low_risk() {
		let risk = score_org_risk(
			&OrgRiskFacts {
				sent_7d: 10_000,
				bounced_7d: 50,
				complaints_7d: 2,
				sent_24h: 1500,
				..facts()
			},
			now(),
		);
		assert_eq!(risk.score, 0);
		assert_eq!(risk.level, RiskLevel::Low);
	}

	#[test]
	fn rates_are_ignored_below_the_minimum_volume() {
		let risk = score_org_risk(
			&OrgRiskFacts {
				sent_7d: 5,
				bounced_7d: 3,
				complaints_7d: 1,
				..facts()
			},
			now(),
		);
		assert!(!ids(&risk).contains(&"bounce_rate_high"));
	}

	#[test]
	fn a_new_org_with_high_complaints_and_a_lookalike_domain_is_critical() {
		let risk = score_org_risk(
			&OrgRiskFacts {
				created_at: hours_ago(5),
				sent_7d: 1000,
				bounced_7d: 80,
				complaints_7d: 5,
				sent_24h: 1000,
				domains: vec![DomainSignals {
					domain: "paypa1-login.xyz".into(),
					signals: vec![
						RiskSignal::new("brand_lookalike", 40, "imitates paypal"),
						RiskSignal::new("domain_age_lt_7d", 20, "2 days"),
					],
				}],
				..facts()
			},
			now(),
		);
		assert_eq!(risk.level, RiskLevel::Critical);
		assert_eq!(risk.score, 100);
		assert_eq!(risk.signals[0].id, "brand_lookalike");
		assert_eq!(risk.signals[0].domain.as_deref(), Some("paypa1-login.xyz"));
		let complaint = risk
			.signals
			.iter()
			.find(|s| s.id == "complaint_rate_high")
			.unwrap();
		assert_eq!(complaint.detail, "Complaint rate 0.50% (block ≥ 0.30%)");
	}

	#[test]
	fn the_same_domain_signal_counts_once_across_many_domains() {
		let fresh = RiskSignal::new("domain_age_lt_7d", 20, "new");
		let risk = score_org_risk(
			&OrgRiskFacts {
				domains: (0..6)
					.map(|i| DomainSignals {
						domain: format!("d{i}.com"),
						signals: vec![fresh.clone()],
					})
					.collect(),
				..facts()
			},
			now(),
		);
		assert_eq!(
			risk.signals
				.iter()
				.filter(|s| s.id == "domain_age_lt_7d")
				.count(),
			1
		);
		assert_eq!(risk.score, 20);
		// The first domain wins a tie.
		assert_eq!(risk.signals[0].domain.as_deref(), Some("d0.com"));
	}

	#[test]
	fn volume_spike_needs_volume_and_a_jump_over_the_trailing_average() {
		let spike = score_org_risk(
			&OrgRiskFacts {
				sent_7d: 3100,
				sent_24h: 3000,
				..facts()
			},
			now(),
		);
		assert!(ids(&spike).contains(&"volume_spike"));
		assert_eq!(
			spike.signals[0].detail,
			"3000 sends in 24h vs ~17/day before"
		);
		let steady = score_org_risk(
			&OrgRiskFacts {
				sent_7d: 7000,
				sent_24h: 1000,
				..facts()
			},
			now(),
		);
		assert!(!ids(&steady).contains(&"volume_spike"));
	}

	#[test]
	fn blocks_and_age_signals() {
		let risk = score_org_risk(
			&OrgRiskFacts {
				created_at: hours_ago(48),
				active_sending_block: true,
				past_sending_blocks: 5,
				is_suspect: true,
				domains_added_24h: 5,
				..facts()
			},
			now(),
		);
		assert_eq!(
			ids(&risk),
			vec![
				"active_sending_block",
				"past_sending_blocks",
				"domain_churn",
				"already_suspect",
				"org_age_lt_7d"
			]
		);
		assert_eq!(risk.signals[1].points, 20);
		assert_eq!(risk.score, 80);
	}

	#[test]
	fn risk_level_thresholds() {
		assert_eq!(risk_level(0), RiskLevel::Low);
		assert_eq!(risk_level(20), RiskLevel::Medium);
		assert_eq!(risk_level(45), RiskLevel::High);
		assert_eq!(risk_level(70), RiskLevel::Critical);
		assert!(RiskLevel::Critical > RiskLevel::High);
	}
}
