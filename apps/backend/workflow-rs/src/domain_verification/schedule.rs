//! When background DNS checks run (`queues/domain-verify-schedule.ts`).
//! Checks hit the zone's authoritative nameservers, so a record is visible
//! seconds after it is saved: poll tightly while the user is likely still on
//! the page, then back off but keep trying for an hour before marking the
//! domain failed.

use std::{sync::LazyLock, time::Duration};

/// BullMQ custom backoff type for domain DNS verification.
pub const DOMAIN_VERIFY_BACKOFF_TYPE: &str = "domain-verify";

/// Delay before the first background check (the fast path already tried).
pub const DOMAIN_VERIFY_INITIAL_DELAY_MS: u64 = 5_000;

/// `(until, every)` in ms from when the user clicked verify.
const PHASES: [(u64, u64); 4] = [
	(60_000, 10_000),
	(5 * 60_000, 20_000),
	(15 * 60_000, 60_000),
	(60 * 60_000, 5 * 60_000),
];

/// Absolute check times from verify start: 5 s, 15 s, 25 s … 1 h.
pub static DOMAIN_VERIFY_CHECK_TIMES_MS: LazyLock<Vec<u64>> = LazyLock::new(|| {
	let mut times = vec![DOMAIN_VERIFY_INITIAL_DELAY_MS];
	for (until, every) in PHASES {
		let mut next = times.last().copied().unwrap_or(0) + every;
		while next <= until {
			times.push(next);
			next += every;
		}
	}
	times
});

/// Number of checks before the domain is marked failed.
pub fn domain_verify_attempts() -> u32 {
	DOMAIN_VERIFY_CHECK_TIMES_MS.len() as u32
}

/// Delay after failed attempt `attempts_made` (1-based) until the next check;
/// 0 past the end.
pub fn domain_verify_backoff_delay(attempts_made: u32) -> Duration {
	let times = &*DOMAIN_VERIFY_CHECK_TIMES_MS;
	let index = attempts_made as usize;
	match (
		index.checked_sub(1).and_then(|i| times.get(i)),
		times.get(index),
	) {
		(Some(current), Some(next)) => Duration::from_millis(next - current),
		_ => Duration::ZERO,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn polls_every_10s_in_the_first_minute() {
		assert_eq!(
			DOMAIN_VERIFY_CHECK_TIMES_MS[..6],
			[5_000, 15_000, 25_000, 35_000, 45_000, 55_000]
		);
	}

	#[test]
	fn keeps_trying_for_an_hour_never_more() {
		let last = *DOMAIN_VERIFY_CHECK_TIMES_MS.last().unwrap();
		assert!(last <= 3_600_000 && last > 3_300_000);
		assert_eq!(domain_verify_attempts(), 37);
	}

	#[test]
	fn backoff_delays_replay_the_absolute_schedule() {
		let mut at = DOMAIN_VERIFY_INITIAL_DELAY_MS;
		let mut replayed = vec![at];
		for made in 1..domain_verify_attempts() {
			let delay = domain_verify_backoff_delay(made);
			assert!(!delay.is_zero());
			at += delay.as_millis() as u64;
			replayed.push(at);
		}
		assert_eq!(replayed, *DOMAIN_VERIFY_CHECK_TIMES_MS);
		assert_eq!(
			domain_verify_backoff_delay(domain_verify_attempts()),
			Duration::ZERO
		);
		assert_eq!(domain_verify_backoff_delay(0), Duration::ZERO);
	}
}
