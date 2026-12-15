//! `POST /v1/webhooks/polar`, port of `routes/webhooks/polar.route.ts`
//! (`processPolarWebhook`).
//!
//! The raw body is verified before anything parses it (failure → 403
//! `webhook_invalid`). The delivery is then claimed by its `webhook-id`
//! (covered by the signature, so it cannot be swapped): a delivery already
//! applied answers `{received: true}` without running again, one still in
//! flight answers 409 so Polar retries later. It is recorded as done only
//! after it applied; a failure releases the claim and answers 500, so
//! Polar's retry runs. No auth extractor: the signature is the credential,
//! and the User-Agent check is skipped for this path in `reloop-service`.

use std::future::Future;

use axum::{Json, body::Bytes, extract::State, http::HeaderMap};
use reloop_service::{ApiError, ApiResult};

use crate::{
	errors,
	idempotency::{
		DedupeStore, WebhookClaim, claim_webhook_delivery, complete_webhook_delivery,
		release_webhook_delivery,
	},
	models::billing::WebhookAccepted,
	polar::webhook::{
		HandleOutcome, PolarEvent, WebhookError, WebhookHeaders, handle_polar_webhook_event,
		verify_polar_webhook,
	},
	state::AppState,
};

/// Polar webhook
///
/// Receives Polar subscription and customer events. Signature is verified with POLAR_WEBHOOK_SECRET.
#[utoipa::path(
	post,
	path = "/v1/webhooks/polar",
	tag = "Billing",
	operation_id = "postApiCreditsV1WebhooksPolar",
	request_body(content = String, content_type = "application/json"),
	responses(
		(status = 200, body = WebhookAccepted),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn polar_webhook(
	State(state): State<AppState>,
	headers: HeaderMap,
	body: Bytes,
) -> ApiResult<Json<WebhookAccepted>> {
	let header = |name: &str| {
		headers
			.get(name)
			.and_then(|v| v.to_str().ok())
			.unwrap_or_default()
			.to_string()
	};
	let signature = WebhookHeaders {
		id: header("webhook-id"),
		timestamp: header("webhook-timestamp"),
		signature: header("webhook-signature"),
	};
	let state = &state;
	process_polar_webhook(
		&state.dedupe,
		&state.config.polar_webhook_secret,
		&body,
		&signature,
		|event| async move { handle_polar_webhook_event(state, &event).await },
	)
	.await?;
	Ok(Json(WebhookAccepted { received: true }))
}

/// What [`process_polar_webhook`] did with a verified delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Processed {
	Applied,
	Duplicate,
}

/// `processPolarWebhook`: verify, dedupe by `webhook-id`, then apply.
pub async fn process_polar_webhook<F, Fut>(
	store: &impl DedupeStore,
	secret: &str,
	body: &[u8],
	headers: &WebhookHeaders,
	handle: F,
) -> ApiResult<Processed>
where
	F: FnOnce(PolarEvent) -> Fut,
	Fut: Future<Output = anyhow::Result<HandleOutcome>>,
{
	let event = match verify_polar_webhook(body, headers, secret) {
		Ok(event) => event,
		Err(WebhookError::Verification(_)) => return Err(errors::webhook_invalid()),
		// Signed by Polar but not an event: a retry would not fix it (the TS
		// answered 500, so Polar retried it for days).
		Err(WebhookError::Malformed) => {
			tracing::warn!("Polar webhook payload is missing type or data");
			return Err(ApiError::malformed_body());
		}
	};

	let claim = claim_webhook_delivery(store, &headers.id).await;
	match claim {
		WebhookClaim::Done => {
			tracing::info!(event_type = %event.event_type, "Duplicate Polar webhook ignored");
			return Ok(Processed::Duplicate);
		}
		WebhookClaim::InProgress => return Err(errors::webhook_in_progress()),
		WebhookClaim::Claimed { .. } | WebhookClaim::Unavailable => {}
	}

	let event_type = event.event_type.clone();
	match handle(event).await {
		Ok(outcome) => {
			if let HandleOutcome::Skipped(reason) = outcome {
				tracing::warn!(
					reason,
					event_type = %event_type,
					"Polar webhook accepted but not applied"
				);
			}
			if let WebhookClaim::Claimed { key } = &claim {
				complete_webhook_delivery(store, key).await;
			}
			Ok(Processed::Applied)
		}
		Err(error) => {
			if let WebhookClaim::Claimed { key } = &claim {
				release_webhook_delivery(store, key).await;
			}
			Err(ApiError::internal(format!(
				"Polar webhook {event_type} failed: {error:#}"
			)))
		}
	}
}

#[cfg(test)]
mod tests {
	use std::sync::atomic::{AtomicUsize, Ordering};

	use super::*;
	use crate::{
		idempotency::tests::MemoryStore,
		polar::webhook::tests::{signed, standard_secret},
	};

	const BODY: &[u8] =
		br#"{"type":"subscription.active","data":{"id":"sub_1","status":"active"}}"#;

	async fn ok(_: PolarEvent) -> anyhow::Result<HandleOutcome> {
		Ok(HandleOutcome::Applied)
	}

	#[tokio::test]
	async fn a_replayed_delivery_is_applied_once() {
		let store = MemoryStore::default();
		let calls = AtomicUsize::new(0);
		let headers = signed(BODY, "msg_replay");
		for expected in [Processed::Applied, Processed::Duplicate] {
			let got =
				process_polar_webhook(&store, &standard_secret(), BODY, &headers, |_| async {
					calls.fetch_add(1, Ordering::SeqCst);
					Ok(HandleOutcome::Applied)
				})
				.await
				.unwrap();
			assert_eq!(got, expected);
		}
		assert_eq!(calls.load(Ordering::SeqCst), 1);
		assert_eq!(
			store
				.values
				.lock()
				.unwrap()
				.get("polar-webhook:msg_replay")
				.map(String::as_str),
			Some("done")
		);
	}

	#[tokio::test]
	async fn a_failed_attempt_is_released_so_the_retry_runs() {
		let store = MemoryStore::default();
		let headers = signed(BODY, "msg_retry");
		let e = process_polar_webhook(&store, &standard_secret(), BODY, &headers, |_| async {
			anyhow::bail!("db down")
		})
		.await
		.unwrap_err();
		assert_eq!(e.status.as_u16(), 500);
		assert!(!format!("{:?}", e.body).contains("db down"));
		let retry = process_polar_webhook(&store, &standard_secret(), BODY, &headers, ok)
			.await
			.unwrap();
		assert_eq!(retry, Processed::Applied);
	}

	#[tokio::test]
	async fn skipped_events_still_count_as_delivered() {
		let store = MemoryStore::default();
		let headers = signed(BODY, "msg_skip");
		process_polar_webhook(&store, &standard_secret(), BODY, &headers, |_| async {
			Ok(HandleOutcome::Skipped("organization_not_found"))
		})
		.await
		.unwrap();
		assert_eq!(
			process_polar_webhook(&store, &standard_secret(), BODY, &headers, ok)
				.await
				.unwrap(),
			Processed::Duplicate
		);
	}

	#[tokio::test]
	async fn a_concurrent_duplicate_is_told_to_retry() {
		let store = MemoryStore::default();
		store
			.values
			.lock()
			.unwrap()
			.insert("polar-webhook:msg_busy".into(), "processing".into());
		let headers = signed(BODY, "msg_busy");
		let e = process_polar_webhook(&store, &standard_secret(), BODY, &headers, ok)
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 409);
	}

	#[tokio::test]
	async fn unsigned_deliveries_are_rejected_before_any_dedupe_write() {
		let store = MemoryStore::default();
		let headers = signed(BODY, "msg_forged");
		let e = process_polar_webhook(&store, "another-secret", BODY, &headers, ok)
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 403);
		assert_eq!(e.body.message, "Invalid Polar webhook signature");
		assert!(store.values.lock().unwrap().is_empty());
		let e = process_polar_webhook(&store, "", BODY, &headers, ok)
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 403);
	}

	#[tokio::test]
	async fn signed_garbage_is_a_400_and_not_claimed() {
		let store = MemoryStore::default();
		let body = br#"{"type":"x"}"#;
		let headers = signed(body, "msg_garbage");
		let e = process_polar_webhook(&store, &standard_secret(), body, &headers, ok)
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 400);
		assert!(store.values.lock().unwrap().is_empty());
	}

	#[tokio::test]
	async fn redis_down_still_processes() {
		let store = MemoryStore {
			fail: true,
			..Default::default()
		};
		let headers = signed(BODY, "msg_noredis");
		assert_eq!(
			process_polar_webhook(&store, &standard_secret(), BODY, &headers, ok)
				.await
				.unwrap(),
			Processed::Applied
		);
	}
}
