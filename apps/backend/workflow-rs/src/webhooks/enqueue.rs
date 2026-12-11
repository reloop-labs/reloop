//! `webhook.delivery.enqueue` (`subscribers/webhook-delivery-enqueue.subscriber.ts`
//! and `lib/webhook-delivery-enqueue.ts`): another service (the webhook
//! service's manual replay) inserted a `pending` delivery row and asks
//! workflow, which owns the queue, to queue it.
//!
//! Anything that can publish on NATS can send this, so the payload is only a
//! pointer: the row decides what is sent and where, and only a
//! never-attempted `pending` row of a live webhook is queued. The job id is
//! the delivery id, so a duplicate message (or the sweeper) is a no-op.

use chrono::NaiveDateTime;
use reloop_webhook_delivery::constants::WEBHOOK_MAX_ATTEMPTS;
use serde_json::Value;

use super::{Deps, store};

/// JetStream stream over the enqueue subject (dedup on `Nats-Msg-Id`).
pub const WEBHOOK_DELIVERY_ENQUEUE_STREAM: &str = "webhook-delivery-enqueue";

/// `whde_` + 1..64 of `[a-z0-9]` (a cuid2).
pub fn is_webhook_delivery_id(value: &str) -> bool {
	value.strip_prefix("whde_").is_some_and(|rest| {
		(1..=64).contains(&rest.len())
			&& rest
				.bytes()
				.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
	})
}

/// `clampWebhookAttempts`: total attempts within `1..=7` (`Math.trunc`).
pub fn clamp_webhook_attempts(attempts: f64) -> u32 {
	if !attempts.is_finite() {
		return WEBHOOK_MAX_ATTEMPTS;
	}
	attempts.trunc().clamp(1.0, f64::from(WEBHOOK_MAX_ATTEMPTS)) as u32
}

/// `firstAttemptDelayMs`: keeps a rate-limit hold the dispatcher put on the row.
pub fn first_attempt_delay_ms(next_retry_at: Option<NaiveDateTime>, now: NaiveDateTime) -> u64 {
	next_retry_at
		.map(|at| (at - now).num_milliseconds().max(0) as u64)
		.unwrap_or(0)
}

/// `canEnqueueDelivery`.
pub fn can_enqueue_delivery(row: &store::EnqueueRow) -> bool {
	row.status == "pending" && row.attempt_number == 0 && !row.webhook_deleted
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnqueuePayload {
	pub delivery_id: String,
	pub attempts: u32,
}

/// `parseEnqueuePayload`: a delivery id and an integer `attempts`.
pub fn parse_enqueue_payload(raw: &Value) -> Option<EnqueuePayload> {
	let object = raw.as_object()?;
	let delivery_id = object.get("deliveryId")?.as_str()?;
	if !is_webhook_delivery_id(delivery_id) {
		return None;
	}
	let attempts = object.get("attempts")?.as_f64()?;
	if attempts.fract() != 0.0 {
		return None;
	}
	Some(EnqueuePayload {
		delivery_id: delivery_id.to_string(),
		attempts: clamp_webhook_attempts(attempts),
	})
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnqueueOutcome {
	Queued,
	InvalidPayload,
	NotFound,
	NotEnqueueable,
	EnqueueFailed,
}

/// Handles one message. Never fails: a bad payload or unknown id is logged
/// and dropped; a row whose enqueue failed is picked up by the sweeper.
pub async fn handle(
	deps: &Deps,
	raw: &Value,
	now: NaiveDateTime,
) -> anyhow::Result<EnqueueOutcome> {
	let Some(payload) = parse_enqueue_payload(raw) else {
		// Not echoing the payload: attacker-controlled and unbounded.
		tracing::warn!("invalid webhook.delivery.enqueue payload; dropped");
		return Ok(EnqueueOutcome::InvalidPayload);
	};
	let Some(row) = store::enqueue_row(&deps.db, &payload.delivery_id).await? else {
		tracing::warn!(delivery_id = %payload.delivery_id, "webhook.delivery.enqueue for unknown delivery; dropped");
		return Ok(EnqueueOutcome::NotFound);
	};
	if !can_enqueue_delivery(&row) {
		tracing::warn!(
			delivery_id = %payload.delivery_id, delivery_status = %row.status,
			attempt_number = row.attempt_number, webhook_deleted = row.webhook_deleted,
			"webhook.delivery.enqueue for a delivery that isn't a new pending one; dropped"
		);
		return Ok(EnqueueOutcome::NotEnqueueable);
	}
	// The row's own limit wins; the message can only lower it.
	let attempts = payload
		.attempts
		.min(clamp_webhook_attempts(f64::from(row.max_attempts)));
	let delay_ms = first_attempt_delay_ms(row.next_retry_at, now);
	if let Err(error) = deps
		.queue
		.enqueue(&payload.delivery_id, attempts, delay_ms)
		.await
	{
		tracing::error!(
			delivery_id = %payload.delivery_id, error = format!("{error:#}"),
			"couldn't queue webhook delivery; the sweeper will retry"
		);
		return Ok(EnqueueOutcome::EnqueueFailed);
	}
	tracing::info!(delivery_id = %payload.delivery_id, attempts, "queued webhook delivery from bus");
	Ok(EnqueueOutcome::Queued)
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn accepts_a_delivery_id_and_integer_attempts_clamped() {
		for (attempts, expected) in [
			(json!(3), 3),
			(json!(3.0), 3),
			(json!(0), 1),
			(json!(-5), 1),
			(json!(99), 7),
		] {
			assert_eq!(
				parse_enqueue_payload(&json!({"deliveryId": "whde_abc123", "attempts": attempts})),
				Some(EnqueuePayload {
					delivery_id: "whde_abc123".into(),
					attempts: expected
				})
			);
		}
	}

	#[test]
	fn rejects_anything_that_isnt_a_delivery_id_and_integer_attempts() {
		let long = format!("whde_{}", "a".repeat(65));
		for raw in [
			json!(null),
			json!([]),
			json!("whde_abc"),
			json!({"deliveryId": "whde_abc"}),
			json!({"deliveryId": "whde_abc", "attempts": 2.5}),
			json!({"deliveryId": "whde_abc", "attempts": "3"}),
			json!({"deliveryId": "whde_", "attempts": 3}),
			json!({"deliveryId": "whde_ABC", "attempts": 3}),
			json!({"deliveryId": "whde_a-b", "attempts": 3}),
			json!({"deliveryId": "whev_abc", "attempts": 3}),
			json!({"deliveryId": long, "attempts": 3}),
			json!({"deliveryId": 5, "attempts": 3}),
		] {
			assert_eq!(parse_enqueue_payload(&raw), None, "{raw}");
		}
	}

	#[test]
	fn only_never_attempted_pending_rows_of_live_webhooks_are_enqueueable() {
		let row = |status: &str, attempt_number, webhook_deleted| store::EnqueueRow {
			status: status.into(),
			attempt_number,
			max_attempts: 7,
			next_retry_at: None,
			webhook_deleted,
		};
		assert!(can_enqueue_delivery(&row("pending", 0, false)));
		assert!(!can_enqueue_delivery(&row("pending", 1, false)));
		assert!(!can_enqueue_delivery(&row("retrying", 0, false)));
		assert!(!can_enqueue_delivery(&row("success", 0, false)));
		assert!(!can_enqueue_delivery(&row("failed", 0, false)));
		assert!(!can_enqueue_delivery(&row("pending", 0, true)));
	}

	#[test]
	fn keeps_the_rate_limit_hold() {
		let now: NaiveDateTime = "2026-01-01T00:00:00".parse().unwrap();
		assert_eq!(first_attempt_delay_ms(None, now), 0);
		assert_eq!(
			first_attempt_delay_ms(Some(now + chrono::Duration::seconds(30)), now),
			30_000
		);
		assert_eq!(
			first_attempt_delay_ms(Some(now - chrono::Duration::seconds(30)), now),
			0
		);
		assert_eq!(clamp_webhook_attempts(f64::NAN), 7);
		assert_eq!(clamp_webhook_attempts(4.9), 4);
	}
}
