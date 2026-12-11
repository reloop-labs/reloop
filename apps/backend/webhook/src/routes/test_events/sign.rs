//! Building a signed test event (TS `signTestEventController`).
//!
//! The caller chooses the payload, so the result must not pass for a real
//! event: the id starts with `whev_test_`, the body carries `"test": true`
//! (inside the signed bytes) and the request has `Reloop-Test: true`, set
//! after the customer's headers so none of them can hide or override it.

use chrono::{DateTime, SecondsFormat, Utc};
use reloop_webhook_delivery::signer::{build_delivery_headers, sign_webhook_body};
use serde_json::{Map, Value};

pub const TEST_EVENT_ID_PREFIX: &str = "whev_test_";
pub const TEST_EVENT_HEADER: &str = "Reloop-Test";

/// `whev_test_<cuid2>`.
pub fn new_test_event_id() -> String {
	format!("{TEST_EVENT_ID_PREFIX}{}", cuid2::create_id())
}

/// What sign-test-event returns and send-test-event sends.
#[derive(Debug, Clone, PartialEq)]
pub struct SignedTestEvent {
	pub url: String,
	/// In send order: `Content-Type`, `User-Agent`, custom headers,
	/// `Reloop-Id`, `Reloop-Timestamp`, `Reloop-Signature`, `Reloop-Test`.
	pub headers: Map<String, Value>,
	/// `{id, type, created_at, data, test: true}`.
	pub body: Map<String, Value>,
	/// The exact bytes that were signed.
	pub raw_body: String,
}

impl SignedTestEvent {
	pub fn event_id(&self) -> &str {
		self.body
			.get("id")
			.and_then(Value::as_str)
			.unwrap_or_default()
	}

	/// Headers as name/value pairs for the HTTP client.
	pub fn header_pairs(&self) -> Vec<(String, String)> {
		self.headers
			.iter()
			.filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_string())))
			.collect()
	}
}

/// The webhook's `custom_headers` column (a JSON object of strings), minus
/// anything named `Reloop-Test` in any case: the marker is always ours.
/// Reserved headers are dropped later by `build_delivery_headers`.
fn custom_headers(column: Option<&Value>) -> Vec<(String, String)> {
	let Some(Value::Object(map)) = column else {
		return Vec::new();
	};
	map.iter()
		.filter(|(name, _)| !name.eq_ignore_ascii_case(TEST_EVENT_HEADER))
		.filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_string())))
		.collect()
}

pub struct TestEventInput<'a> {
	pub url: &'a str,
	/// The decrypted signing secret.
	pub secret: &'a str,
	pub custom_headers: Option<&'a Value>,
	pub event: &'a str,
	pub payload: Map<String, Value>,
	pub event_id: String,
	pub now: DateTime<Utc>,
}

pub fn sign_test_event(input: TestEventInput<'_>) -> SignedTestEvent {
	let mut body = Map::new();
	body.insert("id".into(), Value::String(input.event_id.clone()));
	body.insert("type".into(), Value::String(input.event.to_string()));
	body.insert(
		"created_at".into(),
		Value::String(input.now.to_rfc3339_opts(SecondsFormat::Millis, true)),
	);
	body.insert("data".into(), Value::Object(input.payload));
	body.insert("test".into(), Value::Bool(true));
	// A map of JSON values always serializes.
	let raw_body = serde_json::to_string(&body).unwrap_or_default();

	let timestamp = input.now.timestamp();
	let signature = sign_webhook_body(input.secret, &raw_body, timestamp);
	let custom = custom_headers(input.custom_headers);
	let mut headers: Map<String, Value> =
		build_delivery_headers(&input.event_id, timestamp, &signature, Some(&custom))
			.into_iter()
			.map(|(name, value)| (name, Value::String(value)))
			.collect();
	headers.insert(TEST_EVENT_HEADER.into(), Value::String("true".into()));

	SignedTestEvent {
		url: input.url.to_string(),
		headers,
		body,
		raw_body,
	}
}

#[cfg(test)]
mod tests {
	use reloop_webhook_delivery::signer::verify_webhook_signature;
	use serde_json::json;

	use super::*;

	fn signed(custom: Option<Value>) -> SignedTestEvent {
		let Value::Object(payload) = json!({"email_id": "em_1", "to": ["a@b.com"]}) else {
			unreachable!()
		};
		sign_test_event(TestEventInput {
			url: "https://example.com/hook",
			secret: "whsec_roundtrip",
			custom_headers: custom.as_ref(),
			event: "email.delivered",
			payload,
			event_id: "whev_test_abc".into(),
			now: "2026-07-22T12:00:00Z".parse().unwrap(),
		})
	}

	#[test]
	fn body_is_marked_as_a_test_inside_the_signed_bytes() {
		let event = signed(None);
		assert_eq!(
			event.raw_body,
			r#"{"id":"whev_test_abc","type":"email.delivered","created_at":"2026-07-22T12:00:00.000Z","data":{"email_id":"em_1","to":["a@b.com"]},"test":true}"#
		);
		assert_eq!(
			Value::Object(event.body.clone()),
			serde_json::from_str::<Value>(&event.raw_body).unwrap()
		);
		assert_eq!(event.event_id(), "whev_test_abc");
		assert!(event.event_id().starts_with(TEST_EVENT_ID_PREFIX));
		assert!(new_test_event_id().starts_with(TEST_EVENT_ID_PREFIX));

		// The signature covers the marker: stripping `test` breaks it.
		let header = event.headers["Reloop-Signature"].as_str().unwrap();
		let ts = 1_784_721_600;
		assert_eq!(
			header,
			format!(
				"t={ts},v1={}",
				sign_webhook_body("whsec_roundtrip", &event.raw_body, ts)
			)
		);
		assert!(verify_webhook_signature(
			"whsec_roundtrip",
			&event.raw_body,
			header,
			300,
			ts
		));
		let stripped = event.raw_body.replace(r#","test":true"#, "");
		assert!(!verify_webhook_signature(
			"whsec_roundtrip",
			&stripped,
			header,
			300,
			ts
		));
	}

	#[test]
	fn headers_are_in_ts_order_with_the_test_marker_last() {
		let event = signed(Some(
			json!({"X-Source": "reloop", "Authorization": "Bearer x", "content-type": "text/plain"}),
		));
		let names: Vec<&str> = event.headers.keys().map(String::as_str).collect();
		assert_eq!(
			names,
			[
				"Content-Type",
				"User-Agent",
				"X-Source",
				"Reloop-Id",
				"Reloop-Timestamp",
				"Reloop-Signature",
				"Reloop-Test"
			]
		);
		assert_eq!(event.headers["Content-Type"], "application/json");
		assert_eq!(event.headers["User-Agent"], "Reloop-Webhooks/1.0");
		assert_eq!(event.headers["Reloop-Id"], "whev_test_abc");
		assert_eq!(event.headers["Reloop-Timestamp"], "1784721600");
		assert_eq!(event.headers["Reloop-Test"], "true");
		assert_eq!(event.header_pairs().len(), 7);
	}

	#[test]
	fn customer_headers_cannot_hide_or_override_the_marker() {
		let event = signed(Some(
			json!({"reloop-test": "false", "RELOOP-TEST": "false", "Reloop-Test": "false", "X-Num": 5}),
		));
		let markers: Vec<(&String, &Value)> = event
			.headers
			.iter()
			.filter(|(name, _)| name.eq_ignore_ascii_case(TEST_EVENT_HEADER))
			.collect();
		assert_eq!(markers, [(&"Reloop-Test".to_string(), &json!("true"))]);
		// Non-string values in the column are skipped, not stringified.
		assert!(!event.headers.contains_key("X-Num"));
	}
}
