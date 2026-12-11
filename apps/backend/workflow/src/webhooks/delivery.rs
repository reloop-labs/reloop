//! The `deliver-webhook` job (`handlers/webhook-delivery.handler.ts`): one
//! signed POST of a stored delivery to its endpoint through the SSRF-pinned
//! client, the outcome written to the delivery and its attempt rows, and the
//! endpoint's counters (auto-disable after repeated terminal failures).
//!
//! Never logged: the secret (stored or decrypted), the signature, request
//! or response bodies and custom header values.

use reloop_webhook_delivery::{
	constants::WEBHOOK_RESPONSE_BODY_MAX_CHARS,
	envelope::{build_webhook_envelope, serialize_webhook_envelope},
	http::{ErrorKind, PinnedError, PinnedResponse},
	retry::get_webhook_retry_delay_ms,
	signer::{build_delivery_headers, sign_webhook_body},
};
use serde_json::{Map, Value};

use super::{
	Deps,
	store::{self, AttemptRecord, DeliveryRow},
};

const WEBHOOK_ENDPOINT_FIX: &str = "Check that your webhook endpoint is reachable, returns a 2xx status, and accepts the Reloop signature headers.";
const WEBHOOK_SSRF_FIX: &str = "Use a publicly reachable HTTPS endpoint. Private, loopback, and link-local addresses are blocked.";

/// Shown on the delivery when the signing secret can't be decrypted.
pub const WEBHOOK_SECRET_UNREADABLE_MESSAGE: &str = "The webhook's signing secret couldn't be read, so the event wasn't sent. Rotate the webhook secret to fix it.";

/// What one run of the job did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
	/// No such delivery row.
	NotFound,
	/// The delivery is already `success` or `failed` (a duplicate or
	/// stalled job); nothing was sent.
	AlreadyFinished,
	/// Endpoint deleted or not active: failed without sending.
	EndpointUnavailable,
	/// Secret unreadable: failed for good, not counted against the endpoint.
	SecretUnreadable,
	Delivered {
		status: u16,
	},
	/// Failed and final (last attempt, or SSRF refusal).
	Failed {
		disabled_endpoint: bool,
	},
}

/// The job must be retried (BullMQ applies `webhook-retry`).
#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
	#[error("Webhook delivery failed")]
	Retry { why: String },
	#[error("database error: {0}")]
	Db(#[from] sqlx::Error),
}

/// Attempt `attempt_number` (1-based) of `delivery_id`.
pub async fn process(
	deps: &Deps,
	delivery_id: &str,
	attempt_number: u32,
	is_last_attempt: bool,
) -> Result<Outcome, DeliveryError> {
	let attempt = attempt_number as i32;
	let Some(delivery) = store::delivery(&deps.db, delivery_id).await? else {
		tracing::warn!(delivery_id, "webhook delivery not found; skipping");
		return Ok(Outcome::NotFound);
	};
	if matches!(delivery.status.as_str(), "success" | "failed") {
		tracing::warn!(delivery_id, status = %delivery.status, "webhook delivery already finished; not sending again");
		return Ok(Outcome::AlreadyFinished);
	}
	let Some(webhook) = delivery.webhook.as_ref().filter(|w| !w.deleted) else {
		store::fail_unattempted(
			&deps.db,
			delivery_id,
			attempt,
			"Webhook endpoint was deleted",
		)
		.await?;
		return Ok(Outcome::EndpointUnavailable);
	};
	if webhook.status != "active" {
		store::fail_unattempted(
			&deps.db,
			delivery_id,
			attempt,
			&format!("Webhook is {}", webhook.status),
		)
		.await?;
		tracing::info!(delivery_id, webhook_id = %webhook.id, status = %webhook.status, "webhook not active; not delivering");
		return Ok(Outcome::EndpointUnavailable);
	}

	let event_id = delivery
		.webhook_event_id
		.clone()
		.unwrap_or_else(|| delivery.id.clone());
	let (raw_body, request_body) = envelope_body(&delivery, &event_id);
	let timestamp = chrono::Utc::now().timestamp();

	let secret = match deps.secrets.decrypt(&webhook.secret) {
		Ok(secret) => secret,
		Err(error) => {
			// Wrong or missing key, tampering or a bad stored value. Retrying
			// can't fix it and sending unsigned is not an option. Not counted
			// against the endpoint: it isn't the customer's fault.
			tracing::error!(delivery_id, webhook_id = %webhook.id, error = %error, "webhook secret could not be decrypted; delivery failed");
			store::fail_undecryptable(
				&deps.db,
				delivery_id,
				attempt,
				WEBHOOK_SECRET_UNREADABLE_MESSAGE,
			)
			.await?;
			return Ok(Outcome::SecretUnreadable);
		}
	};
	let signature = sign_webhook_body(&secret, &raw_body, timestamp);
	drop(secret);
	let custom = custom_headers(webhook.custom_headers.as_ref());
	let headers = build_delivery_headers(&event_id, timestamp, &signature, Some(&custom));
	let request_headers: Map<String, Value> = headers
		.iter()
		.map(|(name, value)| (name.clone(), Value::String(value.clone())))
		.collect();

	let result = deps.http.post(&webhook.url, headers, raw_body).await;
	match result {
		Err(error) => {
			on_request_error(
				deps,
				&delivery,
				&webhook.id,
				&webhook.url,
				&request_headers,
				&request_body,
				attempt_number,
				is_last_attempt,
				error,
			)
			.await
		}
		Ok(response) => {
			on_response(
				deps,
				&delivery,
				&webhook.id,
				&webhook.url,
				&request_headers,
				&request_body,
				attempt_number,
				is_last_attempt,
				response,
			)
			.await
		}
	}
}

/// The exact signed bytes and the stored `request_body`. Manually fired
/// events (`webhook.triggered`) carry `source: "manual"` after `data`.
pub fn envelope_body(delivery: &DeliveryRow, event_id: &str) -> (String, Value) {
	let data = match &delivery.event_data {
		Value::Object(map) => map.clone(),
		_ => Map::new(),
	};
	let created_at = delivery
		.event_created_at
		.unwrap_or(delivery.created_at)
		.and_utc();
	let envelope = build_webhook_envelope(
		event_id,
		delivery.event_type.clone(),
		Some(created_at),
		data,
	);
	if delivery.event_source.as_deref() == Some("manual") {
		let mut value = serde_json::to_value(&envelope).unwrap_or(Value::Null);
		if let Value::Object(map) = &mut value {
			map.insert("source".into(), Value::String("manual".into()));
		}
		let raw = serde_json::to_string(&value).unwrap_or_default();
		(raw, value)
	} else {
		let raw = serialize_webhook_envelope(&envelope);
		let value = serde_json::to_value(&envelope).unwrap_or(Value::Null);
		(raw, value)
	}
}

/// `webhook.custom_headers` (a JSON object of strings) in stored order.
/// Non-string values are dropped; `build_delivery_headers` drops reserved names.
pub fn custom_headers(raw: Option<&Value>) -> Vec<(String, String)> {
	match raw {
		Some(Value::Object(map)) => map
			.iter()
			.filter_map(|(name, value)| value.as_str().map(|v| (name.clone(), v.to_string())))
			.collect(),
		_ => Vec::new(),
	}
}

fn next_retry_at(status: &str, attempt_number: u32) -> Option<chrono::NaiveDateTime> {
	(status == "retrying").then(|| {
		store::now_ms()
			+ chrono::Duration::milliseconds(get_webhook_retry_delay_ms(attempt_number) as i64)
	})
}

#[allow(clippy::too_many_arguments)]
async fn on_request_error(
	deps: &Deps,
	delivery: &DeliveryRow,
	webhook_id: &str,
	url: &str,
	request_headers: &Map<String, Value>,
	request_body: &Value,
	attempt_number: u32,
	is_last_attempt: bool,
	error: PinnedError,
) -> Result<Outcome, DeliveryError> {
	let is_ssrf = error.kind == ErrorKind::Ssrf;
	// The detailed reason can describe internal addresses or the remote
	// network; it goes to the logs. The row (customer-visible) gets the
	// summary.
	tracing::error!(
		delivery_id = %delivery.id, webhook_id, kind = error.kind.as_str(), error = %error.message,
		"webhook delivery network/ssrf error"
	);
	let public = error.public_message().to_string();
	let status = if is_last_attempt || is_ssrf {
		"failed"
	} else {
		"retrying"
	};
	store::record_attempt(
		&deps.db,
		AttemptRecord {
			delivery_id: &delivery.id,
			status,
			attempt_number: attempt_number as i32,
			request_url: url,
			request_headers,
			request_body,
			response_status: None,
			response_body: None,
			response_headers: None,
			duration_ms: clamp_ms(error.duration_ms),
			error_message: Some(&public),
			next_retry_at: next_retry_at(status, attempt_number),
			succeeded: false,
		},
	)
	.await?;
	if status == "failed" {
		let disabled = record_terminal(deps, webhook_id, false).await?;
		// SSRF is a permanent configuration error: never retried.
		return Ok(Outcome::Failed {
			disabled_endpoint: disabled,
		});
	}
	let fix = if is_ssrf {
		WEBHOOK_SSRF_FIX
	} else {
		WEBHOOK_ENDPOINT_FIX
	};
	tracing::info!(delivery_id = %delivery.id, fix, "webhook delivery will retry");
	Err(DeliveryError::Retry { why: public })
}

#[allow(clippy::too_many_arguments)]
async fn on_response(
	deps: &Deps,
	delivery: &DeliveryRow,
	webhook_id: &str,
	url: &str,
	request_headers: &Map<String, Value>,
	request_body: &Value,
	attempt_number: u32,
	is_last_attempt: bool,
	response: PinnedResponse,
) -> Result<Outcome, DeliveryError> {
	let response_text = truncate_body(&response.body);
	let succeeded = (200..300).contains(&response.status);
	let status = if succeeded {
		"success"
	} else if is_last_attempt {
		"failed"
	} else {
		"retrying"
	};
	tracing::info!(delivery_id = %delivery.id, status = response.status, succeeded, "webhook response received");
	let error_message = (!succeeded).then(|| {
		format!(
			"HTTP {}: {}",
			response.status,
			js_slice(&response_text, 200)
		)
	});
	let response_headers: Map<String, Value> = response
		.headers
		.iter()
		.map(|(name, value)| (name.clone(), Value::String(value.clone())))
		.collect();
	store::record_attempt(
		&deps.db,
		AttemptRecord {
			delivery_id: &delivery.id,
			status,
			attempt_number: attempt_number as i32,
			request_url: url,
			request_headers,
			request_body,
			response_status: Some(i32::from(response.status)),
			response_body: Some(&response_text),
			response_headers: Some(&response_headers),
			duration_ms: clamp_ms(response.duration_ms),
			error_message: error_message.as_deref(),
			next_retry_at: next_retry_at(status, attempt_number),
			succeeded,
		},
	)
	.await?;

	if succeeded || is_last_attempt {
		let disabled = record_terminal(deps, webhook_id, succeeded).await?;
		return Ok(if succeeded {
			Outcome::Delivered {
				status: response.status,
			}
		} else {
			Outcome::Failed {
				disabled_endpoint: disabled,
			}
		});
	}
	store::touch_webhook(&deps.db, webhook_id).await?;
	Err(DeliveryError::Retry {
		why: format!(
			"Webhook endpoint returned HTTP {}: {}",
			response.status,
			js_slice(&response_text, 200)
		),
	})
}

/// Counts the final outcome; returns whether it disabled the endpoint.
async fn record_terminal(
	deps: &Deps,
	webhook_id: &str,
	succeeded: bool,
) -> Result<bool, DeliveryError> {
	let outcome = store::record_terminal_outcome(&deps.db, webhook_id, succeeded).await?;
	let disabled = outcome.as_ref().is_some_and(|o| o.disabled);
	if let Some(outcome) = outcome.filter(|o| o.disabled) {
		tracing::warn!(
			webhook_id,
			consecutive_failures = outcome.consecutive_failures,
			"webhook disabled due to consecutive failures exceeding limit"
		);
	}
	Ok(disabled)
}

fn clamp_ms(ms: u64) -> i32 {
	i32::try_from(ms).unwrap_or(i32::MAX)
}

/// JavaScript `s.slice(0, n)` on UTF-16 code units, never splitting a
/// character (a surrogate pair at the boundary is dropped whole).
pub fn js_slice(s: &str, max_units: usize) -> &str {
	let mut units = 0;
	for (index, ch) in s.char_indices() {
		units += ch.len_utf16();
		if units > max_units {
			return &s[..index];
		}
	}
	s
}

/// `truncateBody`: at most [`WEBHOOK_RESPONSE_BODY_MAX_CHARS`] UTF-16 units,
/// then `…[truncated]`.
pub fn truncate_body(body: &str) -> String {
	let cut = js_slice(body, WEBHOOK_RESPONSE_BODY_MAX_CHARS);
	if cut.len() == body.len() {
		body.to_string()
	} else {
		format!("{cut}…[truncated]")
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn row(source: Option<&str>) -> DeliveryRow {
		DeliveryRow {
			id: "whde_1".into(),
			status: "pending".into(),
			webhook_event_id: Some("whev_test".into()),
			event_type: "email.delivered".into(),
			event_data: json!({"email_id": "em_1", "from": "a@b.com", "to": ["c@d.com"], "subject": "Hi", "status": "delivered"}),
			created_at: "2026-07-22T12:00:00".parse().unwrap(),
			event_created_at: None,
			event_source: source.map(Into::into),
			webhook: None,
		}
	}

	/// Same bytes and signature as the TS envelope golden vector.
	#[test]
	fn envelope_matches_the_ts_golden_vector() {
		let (raw, stored) = envelope_body(&row(Some("email")), "whev_test");
		assert_eq!(
			raw,
			r#"{"id":"whev_test","type":"email.delivered","created_at":"2026-07-22T12:00:00.000Z","data":{"email_id":"em_1","from":"a@b.com","to":["c@d.com"],"subject":"Hi","status":"delivered"}}"#
		);
		assert_eq!(serde_json::to_string(&stored).unwrap(), raw);
		assert_eq!(
			sign_webhook_body("whsec_roundtrip", &raw, 1_784_700_000),
			"51b17d03ea59d5fd3330baae6f9f57eeedc73f38c096c27965aa18d7148edcd5"
		);
	}

	/// `deliveryEnvelope`: manual events get `source` after `data`.
	#[test]
	fn manual_events_are_marked() {
		let (raw, stored) = envelope_body(&row(Some("manual")), "whev_test");
		assert!(
			raw.ends_with(r#""status":"delivered"},"source":"manual"}"#),
			"{raw}"
		);
		assert_eq!(stored["source"], "manual");
		let (raw, _) = envelope_body(&row(None), "whev_test");
		assert!(!raw.contains("source"));
	}

	#[test]
	fn custom_headers_keep_order_and_drop_non_strings() {
		let headers = custom_headers(Some(&json!({"X-B": "1", "X-A": "2", "X-N": 3})));
		assert_eq!(
			headers,
			[("X-B".into(), "1".into()), ("X-A".into(), "2".into())]
		);
		assert!(custom_headers(Some(&json!("x"))).is_empty());
	}

	#[test]
	fn truncation_counts_utf16_units_like_js() {
		assert_eq!(js_slice("héllo", 2), "hé");
		// 😀 is two UTF-16 units: never split.
		assert_eq!(js_slice("a😀b", 2), "a");
		assert_eq!(js_slice("a😀b", 3), "a😀");
		let long = "x".repeat(WEBHOOK_RESPONSE_BODY_MAX_CHARS + 5);
		let cut = truncate_body(&long);
		assert!(cut.ends_with("…[truncated]"));
		assert_eq!(
			cut.chars().filter(|c| *c == 'x').count(),
			WEBHOOK_RESPONSE_BODY_MAX_CHARS
		);
		assert_eq!(truncate_body("ok"), "ok");
	}
}
