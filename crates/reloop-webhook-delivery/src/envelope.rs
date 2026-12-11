//! The JSON body of every webhook, a port of
//! `packages/webhook-delivery/src/envelope.ts`.

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// `{id, type, created_at, data}`, serialized in that order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebhookEnvelope {
	pub id: String,
	#[serde(rename = "type")]
	pub event_type: String,
	/// ISO 8601 in UTC with milliseconds, like `Date.toISOString()`.
	pub created_at: String,
	pub data: Map<String, Value>,
}

/// `buildWebhookEnvelope`. `created_at` defaults to now.
pub fn build_webhook_envelope(
	id: impl Into<String>,
	event_type: impl Into<String>,
	created_at: Option<DateTime<Utc>>,
	data: Map<String, Value>,
) -> WebhookEnvelope {
	WebhookEnvelope {
		id: id.into(),
		event_type: event_type.into(),
		created_at: created_at
			.unwrap_or_else(Utc::now)
			.to_rfc3339_opts(SecondsFormat::Millis, true),
		data,
	}
}

/// `serializeWebhookEnvelope`: the exact bytes that are signed and sent.
/// Sign the returned string itself; re-serializing may not reproduce it.
pub fn serialize_webhook_envelope(envelope: &WebhookEnvelope) -> String {
	// A struct of strings and a JSON map cannot fail to serialize.
	serde_json::to_string(envelope).unwrap_or_default()
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::signer::{format_signature_header, sign_webhook_body, verify_webhook_signature};

	/// Same body and signature as the TS envelope test.
	#[test]
	fn serialized_body_matches_typescript_and_is_what_gets_signed() {
		let Value::Object(data) = json!({
			"email_id": "em_1",
			"from": "a@b.com",
			"to": ["c@d.com"],
			"subject": "Hi",
			"status": "delivered",
		}) else {
			unreachable!()
		};
		let created = "2026-07-22T12:00:00Z".parse().unwrap();
		let envelope = build_webhook_envelope("whev_test", "email.delivered", Some(created), data);
		let raw = serialize_webhook_envelope(&envelope);
		assert_eq!(
			raw,
			r#"{"id":"whev_test","type":"email.delivered","created_at":"2026-07-22T12:00:00.000Z","data":{"email_id":"em_1","from":"a@b.com","to":["c@d.com"],"subject":"Hi","status":"delivered"}}"#
		);
		let ts = 1_784_700_000;
		let sig = sign_webhook_body("whsec_roundtrip", &raw, ts);
		assert_eq!(
			sig,
			"51b17d03ea59d5fd3330baae6f9f57eeedc73f38c096c27965aa18d7148edcd5"
		);
		let header = format_signature_header(ts, &sig);
		assert!(verify_webhook_signature(
			"whsec_roundtrip",
			&raw,
			&header,
			300,
			ts
		));
	}
}
