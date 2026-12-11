//! Pacing for the send loop (`lib/campaign/batch.ts`).
//!
//! A campaign is a sequential batch workflow, not a fan-out. Mail `/send`
//! caps a user at 50/min and an organization at 100/min, so one batch of
//! [`BATCH_SIZE`] runs, then the next waits a full window.

use std::time::Duration;

use chrono::{DateTime, Utc};

pub const BATCH_SIZE: i64 = 40;
pub const BATCH_DELAY: Duration = Duration::from_secs(60);
pub const RATE_LIMIT_FALLBACK_SECONDS: u64 = 60;
/// Out of credits or over the plan's daily cap (402): poll slowly so the
/// campaign resumes on its own after a top-up, an upgrade or the daily reset.
pub const QUOTA_RETRY_DELAY: Duration = Duration::from_secs(15 * 60);
/// Upper bound on a `Retry-After` we honor. TS had none; a bogus header
/// (or an HTTP date far in the future) must not park a campaign for years.
pub const MAX_RETRY_AFTER_SECONDS: u64 = 60 * 60;

/// Why the next batch is delayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pause {
	/// Normal pacing between batches.
	Window,
	/// Mail answered 429 (with its `Retry-After`, if any), or could not be
	/// reached at all.
	RateLimited { retry_after_seconds: Option<u64> },
	/// Mail answered 402.
	Quota,
}

/// `nextBatchDelayMs`.
pub fn next_batch_delay(pause: Pause) -> Duration {
	match pause {
		Pause::Quota => QUOTA_RETRY_DELAY,
		Pause::RateLimited {
			retry_after_seconds,
		} => {
			let seconds = retry_after_seconds
				.unwrap_or(RATE_LIMIT_FALLBACK_SECONDS)
				.min(MAX_RETRY_AFTER_SECONDS);
			Duration::from_secs(seconds).max(BATCH_DELAY)
		}
		Pause::Window => BATCH_DELAY,
	}
}

/// `parseRetryAfter`: delta-seconds (rounded up) or an HTTP date, relative
/// to `now`; `None` for a missing or unparsable value.
pub fn parse_retry_after(value: Option<&str>, now: DateTime<Utc>) -> Option<u64> {
	let trimmed = value?.trim();
	if trimmed.is_empty() {
		return None;
	}
	if let Ok(seconds) = trimmed.parse::<f64>()
		&& seconds.is_finite()
		&& seconds >= 0.0
	{
		return Some(seconds.ceil().min(u64::MAX as f64) as u64);
	}
	let date = DateTime::parse_from_rfc2822(trimmed).ok()?;
	let ms = (date.with_timezone(&Utc) - now).num_milliseconds();
	Some(if ms <= 0 {
		0
	} else {
		(ms as u64).div_ceil(1000)
	})
}

#[cfg(test)]
mod tests {
	use chrono::TimeZone;

	use super::*;

	#[test]
	fn keeps_each_batch_under_the_per_user_send_cap() {
		const { assert!(BATCH_SIZE <= 50) };
		assert_eq!(next_batch_delay(Pause::Window), Duration::from_secs(60));
	}

	#[test]
	fn honors_retry_after_but_never_less_than_one_window() {
		let rl = |s| Pause::RateLimited {
			retry_after_seconds: s,
		};
		assert_eq!(next_batch_delay(rl(None)), Duration::from_secs(60));
		assert_eq!(next_batch_delay(rl(Some(5))), Duration::from_secs(60));
		assert_eq!(next_batch_delay(rl(Some(120))), Duration::from_secs(120));
		assert_eq!(
			next_batch_delay(rl(Some(10_000_000))),
			Duration::from_secs(MAX_RETRY_AFTER_SECONDS)
		);
	}

	#[test]
	fn polls_slowly_after_a_quota_block() {
		assert_eq!(next_batch_delay(Pause::Quota), Duration::from_secs(900));
	}

	#[test]
	fn parses_retry_after() {
		let now = Utc.with_ymd_and_hms(2026, 12, 11, 10, 0, 0).unwrap();
		assert_eq!(parse_retry_after(Some("30"), now), Some(30));
		assert_eq!(parse_retry_after(Some(" 1.2 "), now), Some(2));
		assert_eq!(parse_retry_after(Some("0"), now), Some(0));
		assert_eq!(
			parse_retry_after(Some("Fri, 11 Dec 2026 10:01:30 GMT"), now),
			Some(90)
		);
		assert_eq!(
			parse_retry_after(Some("Fri, 11 Dec 2026 09:00:00 GMT"), now),
			Some(0)
		);
		assert_eq!(parse_retry_after(None, now), None);
		assert_eq!(parse_retry_after(Some(""), now), None);
		assert_eq!(parse_retry_after(Some("soon"), now), None);
		assert_eq!(parse_retry_after(Some("-5"), now), None);
	}
}
