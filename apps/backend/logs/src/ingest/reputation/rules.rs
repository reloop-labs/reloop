//! Delivery-reputation thresholds and evaluation, pure. The same rules as
//! `packages/db/src/reputation.ts`, which the dashboard and the email
//! service use; change both together.
//!
//! Industry-aligned defaults:
//!  - Spam complaint: warn 0.1%, block 0.3% (Gmail / Yahoo sender requirements)
//!  - Hard bounce:    warn 3%,   block 5%
//!  - Minimum volume floor (100 sent / window) so a 1-of-2 bounce (50%)
//!    never blocks a new sender.

use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
	pub min_sent: f64,
	pub bounce_warn_rate: f64,
	pub bounce_block_rate: f64,
	pub complaint_warn_rate: f64,
	pub complaint_block_rate: f64,
}

impl Thresholds {
	pub const DEFAULT: Self = Self {
		min_sent: 100.0,
		bounce_warn_rate: 0.03,
		bounce_block_rate: 0.05,
		complaint_warn_rate: 0.001,
		complaint_block_rate: 0.003,
	};

	/// `REPUTATION_THRESHOLDS`: each value from its env var, read once.
	pub fn from_env() -> Self {
		let read = |name: &str, default: f64| match std::env::var(name) {
			Ok(value) => js_number(&value),
			Err(_) => default,
		};
		let d = Self::DEFAULT;
		Self {
			min_sent: read("REPUTATION_MIN_SENT", d.min_sent),
			bounce_warn_rate: read("REPUTATION_BOUNCE_WARN", d.bounce_warn_rate),
			bounce_block_rate: read("REPUTATION_BOUNCE_BLOCK", d.bounce_block_rate),
			complaint_warn_rate: read("REPUTATION_COMPLAINT_WARN", d.complaint_warn_rate),
			complaint_block_rate: read("REPUTATION_COMPLAINT_BLOCK", d.complaint_block_rate),
		}
	}
}

pub static THRESHOLDS: LazyLock<Thresholds> = LazyLock::new(Thresholds::from_env);

/// `Number(string)` for the decimal forms an env var holds: blank is 0,
/// anything unparsable is NaN (which never trips a `>=` threshold).
fn js_number(value: &str) -> f64 {
	let trimmed = value.trim();
	if trimmed.is_empty() {
		return 0.0;
	}
	match trimmed {
		"Infinity" | "+Infinity" => f64::INFINITY,
		"-Infinity" => f64::NEG_INFINITY,
		_ if trimmed
			.chars()
			.any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E') =>
		{
			f64::NAN
		}
		_ => trimmed.parse().unwrap_or(f64::NAN),
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
	BounceRate,
	ComplaintRate,
}

impl Reason {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::BounceRate => "bounce_rate",
			Self::ComplaintRate => "complaint_rate",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
	pub sent: i64,
	pub bounced: i64,
	pub complaint: i64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Verdict {
	pub blocked: bool,
	pub warned: bool,
	pub reason: Option<Reason>,
	pub bounce_rate: f64,
	pub complaint_rate: f64,
}

/// `reputationRates`.
pub fn rates(counts: Counts) -> (f64, f64) {
	let sent = counts.sent.max(0);
	if sent == 0 {
		return (0.0, 0.0);
	}
	(
		counts.bounced as f64 / sent as f64,
		counts.complaint as f64 / sent as f64,
	)
}

/// `evaluateReputation`.
pub fn evaluate(counts: Counts, t: &Thresholds) -> Verdict {
	let (bounce_rate, complaint_rate) = rates(counts);
	let verdict = |blocked, warned, reason| Verdict {
		blocked,
		warned,
		reason,
		bounce_rate,
		complaint_rate,
	};
	if (counts.sent as f64) < t.min_sent {
		return verdict(false, false, None);
	}
	// Complaint signal dominates: a spam complaint harms shared IP reputation
	// far more than a bounce.
	if complaint_rate >= t.complaint_block_rate {
		return verdict(true, true, Some(Reason::ComplaintRate));
	}
	if bounce_rate >= t.bounce_block_rate {
		return verdict(true, true, Some(Reason::BounceRate));
	}
	let complaint_warned = complaint_rate >= t.complaint_warn_rate;
	let warned = complaint_warned || bounce_rate >= t.bounce_warn_rate;
	let reason = match (warned, complaint_warned) {
		(false, _) => None,
		(true, true) => Some(Reason::ComplaintRate),
		(true, false) => Some(Reason::BounceRate),
	};
	verdict(false, warned, reason)
}

/// `blockTtlSeconds`: escalating cooldown 1h → 24h → 7d.
pub fn block_ttl_seconds(prior_blocks: i64) -> i64 {
	match prior_blocks {
		..=0 => 3600,
		1 => 86400,
		_ => 7 * 86400,
	}
}

/// `REPUTATION_NOTICE_REPEAT_SECONDS`: each warning level is emailed at most
/// once per window; a higher level always goes out.
pub const NOTICE_REPEAT_SECONDS: i64 = 24 * 3600;

/// Level of the pause notice; 1–3 are warnings.
pub const PAUSED_NOTICE_LEVEL: i16 = 4;

fn level_for_rate(rate: f64, warn: f64, block: f64) -> i16 {
	if rate < warn {
		return 0;
	}
	let step = (block - warn) / 3.0;
	if rate >= warn + 2.0 * step {
		3
	} else if rate >= warn + step {
		2
	} else {
		1
	}
}

/// `reputationNoticeLevel`: the band between the warn and block rates is
/// split into thirds (bounce 3% → 3.67% → 4.33% → pause at 5%). 0 when no
/// notice is due (below the volume floor, under warn, or already blocked).
pub fn notice_level(counts: Counts, t: &Thresholds) -> i16 {
	let verdict = evaluate(counts, t);
	if !verdict.warned || verdict.blocked {
		return 0;
	}
	level_for_rate(verdict.bounce_rate, t.bounce_warn_rate, t.bounce_block_rate).max(
		level_for_rate(
			verdict.complaint_rate,
			t.complaint_warn_rate,
			t.complaint_block_rate,
		),
	)
}

#[cfg(test)]
mod tests {
	//! The cases of packages/db/test/reputation.test.ts, plus boundaries.
	use super::*;

	const T: Thresholds = Thresholds::DEFAULT;

	fn counts(sent: i64, bounced: i64, complaint: i64) -> Counts {
		Counts {
			sent,
			bounced,
			complaint,
		}
	}

	#[test]
	fn computes_rates() {
		assert_eq!(rates(counts(1000, 50, 3)), (0.05, 0.003));
		assert_eq!(rates(counts(0, 0, 0)), (0.0, 0.0));
		assert_eq!(rates(counts(-5, 1, 1)), (0.0, 0.0));
	}

	#[test]
	fn ignores_low_volume_senders_below_the_floor() {
		let v = evaluate(counts(2, 1, 0), &T);
		assert!(!v.blocked && !v.warned);
		assert_eq!(v.reason, None);
		assert_eq!(v.bounce_rate, 0.5);
		// 99 sent with every one bounced still never blocks; 100 does.
		assert!(!evaluate(counts(99, 99, 99), &T).blocked);
		assert!(evaluate(counts(100, 5, 0), &T).blocked);
	}

	#[test]
	fn blocks_on_complaint_rate_at_point_three_percent() {
		let v = evaluate(counts(1000, 10, 3), &T);
		assert!(v.blocked && v.warned);
		assert_eq!(v.reason, Some(Reason::ComplaintRate));
		assert!(!evaluate(counts(1000, 10, 2), &T).blocked);
	}

	#[test]
	fn blocks_on_bounce_rate_at_five_percent() {
		let v = evaluate(counts(1000, 60, 0), &T);
		assert!(v.blocked);
		assert_eq!(v.reason, Some(Reason::BounceRate));
		assert!(evaluate(counts(1000, 50, 0), &T).blocked);
		assert!(!evaluate(counts(1000, 49, 0), &T).blocked);
	}

	#[test]
	fn complaint_wins_when_both_block() {
		assert_eq!(
			evaluate(counts(1000, 80, 5), &T).reason,
			Some(Reason::ComplaintRate)
		);
	}

	#[test]
	fn warns_without_blocking_in_the_amber_zone() {
		let v = evaluate(counts(1000, 35, 1), &T);
		assert!(!v.blocked && v.warned);
		assert_eq!(v.reason, Some(Reason::ComplaintRate));
		let v = evaluate(counts(1000, 30, 0), &T);
		assert!(v.warned);
		assert_eq!(v.reason, Some(Reason::BounceRate));
		assert!(!evaluate(counts(1000, 29, 0), &T).warned);
	}

	#[test]
	fn healthy_sender_is_neither_warned_nor_blocked() {
		let v = evaluate(counts(1000, 5, 0), &T);
		assert!(!v.blocked && !v.warned);
		assert_eq!(v.reason, None);
	}

	#[test]
	fn block_ttl_escalates() {
		assert_eq!(block_ttl_seconds(0), 3600);
		assert_eq!(block_ttl_seconds(1), 86400);
		assert_eq!(block_ttl_seconds(2), 7 * 86400);
		assert_eq!(block_ttl_seconds(5), 7 * 86400);
		assert_eq!(block_ttl_seconds(-1), 3600);
	}

	#[test]
	fn notice_level_bands() {
		let at = |bounced, complaint| notice_level(counts(1000, bounced, complaint), &T);
		assert_eq!(at(29, 0), 0);
		assert_eq!(notice_level(counts(50, 20, 0), &T), 0);
		assert_eq!(at(30, 0), 1);
		assert_eq!(at(36, 0), 1);
		assert_eq!(at(37, 0), 2);
		assert_eq!(at(43, 0), 2);
		assert_eq!(at(44, 0), 3);
		assert_eq!(at(49, 0), 3);
		// Blocked: the pause email covers it.
		assert_eq!(at(50, 0), 0);
		// Worse of bounce and complaint.
		assert_eq!(at(30, 2), 2);
		// Complaint bands: 0.1% → 0.167% → 0.233% → pause at 0.3%.
		assert_eq!(notice_level(counts(10_000, 0, 10), &T), 1);
		assert_eq!(notice_level(counts(10_000, 0, 17), &T), 2);
		assert_eq!(notice_level(counts(10_000, 0, 24), &T), 3);
		assert_eq!(notice_level(counts(10_000, 0, 30), &T), 0);
	}

	#[test]
	fn env_numbers_parse_like_js_number() {
		assert_eq!(js_number("200"), 200.0);
		assert_eq!(js_number(" 0.04 "), 0.04);
		assert_eq!(js_number(""), 0.0);
		assert_eq!(js_number("1e-3"), 0.001);
		assert!(js_number("abc").is_nan());
		assert!(js_number("inf").is_nan());
		assert_eq!(js_number("Infinity"), f64::INFINITY);
	}
}
