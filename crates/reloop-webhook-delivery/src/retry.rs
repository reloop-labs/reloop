//! The documented retry schedule, a port of
//! `packages/webhook-delivery/src/retry-schedule.ts`. The delays are applied
//! by the delivery worker's `webhook-retry` backoff strategy.

use crate::constants::WEBHOOK_MAX_ATTEMPTS;

/// Delay (ms) after a failed attempt, before the next one. Index 0 is the
/// delay before attempt 2. Schedule: attempt 1 immediately, then after 5 s,
/// 5 min, 30 min, 2 h, 5 h and 10 h.
pub const WEBHOOK_RETRY_DELAYS_MS: [u64; 6] = [
	5_000,
	5 * 60_000,
	30 * 60_000,
	2 * 60 * 60_000,
	5 * 60 * 60_000,
	10 * 60 * 60_000,
];

/// `getWebhookRetryDelayMs`: the delay before the next attempt, given how
/// many attempts have failed (1 after the first failure). Past the end of
/// the schedule, the last delay.
pub fn get_webhook_retry_delay_ms(attempts_made: u32) -> u64 {
	let index = (attempts_made.max(1) - 1) as usize;
	WEBHOOK_RETRY_DELAYS_MS[index.min(WEBHOOK_RETRY_DELAYS_MS.len() - 1)]
}

/// `resolveWebhookMaxAttempts`: a webhook's `max_retries` is total attempts
/// (including the first), clamped to `1..=WEBHOOK_MAX_ATTEMPTS`; absent or
/// not finite means the maximum.
pub fn resolve_webhook_max_attempts(max_retries: Option<f64>) -> u32 {
	match max_retries {
		Some(n) if n.is_finite() => n.floor().clamp(1.0, f64::from(WEBHOOK_MAX_ATTEMPTS)) as u32,
		_ => WEBHOOK_MAX_ATTEMPTS,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn matches_the_documented_schedule() {
		assert_eq!(get_webhook_retry_delay_ms(1), 5_000);
		assert_eq!(get_webhook_retry_delay_ms(2), 5 * 60_000);
		assert_eq!(get_webhook_retry_delay_ms(3), 30 * 60_000);
		assert_eq!(get_webhook_retry_delay_ms(4), 2 * 60 * 60_000);
		assert_eq!(get_webhook_retry_delay_ms(5), 5 * 60 * 60_000);
		assert_eq!(get_webhook_retry_delay_ms(6), 10 * 60 * 60_000);
		assert_eq!(get_webhook_retry_delay_ms(99), 10 * 60 * 60_000);
		assert_eq!(get_webhook_retry_delay_ms(0), 5_000);
	}

	#[test]
	fn clamps_max_attempts() {
		assert_eq!(resolve_webhook_max_attempts(None), 7);
		assert_eq!(resolve_webhook_max_attempts(Some(f64::NAN)), 7);
		assert_eq!(resolve_webhook_max_attempts(Some(0.0)), 1);
		assert_eq!(resolve_webhook_max_attempts(Some(-3.0)), 1);
		assert_eq!(resolve_webhook_max_attempts(Some(3.9)), 3);
		assert_eq!(resolve_webhook_max_attempts(Some(50.0)), 7);
	}
}
