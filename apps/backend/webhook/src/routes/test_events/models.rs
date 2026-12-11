//! Request and response bodies of sign-test-event and send-test-event
//! (`WebhookModel.signTestEvent*` / `sendTestEvent*`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use utoipa::ToSchema;

use super::{
	body::{invalid, utf16_len},
	deliver::Delivery,
	sign::SignedTestEvent,
};
use crate::{config::MAX_TRIGGER_PAYLOAD_BYTES, events::is_known_event};

/// Longest webhook or session id accepted.
const ID_MAX_LENGTH: usize = 255;

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignTestEventBody {
	/// Webhook ID to sign test payload for
	pub webhook_id: String,
	/// Event ID from the webhook event catalog
	#[schema(example = "email.sent")]
	pub event: String,
	/// Event payload (becomes envelope.data)
	#[schema(value_type = Object)]
	pub payload: Map<String, Value>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SendTestEventBody {
	/// Webhook ID to send the test event for
	pub webhook_id: String,
	/// Event ID from the webhook event catalog
	#[schema(example = "email.sent")]
	pub event: String,
	/// Event payload (becomes envelope.data)
	#[schema(value_type = Object)]
	pub payload: Map<String, Value>,
	/// Send to a `reloop webhooks listen` session instead of the webhook URL
	#[serde(default)]
	pub listener_session_id: Option<String>,
}

/// What TypeBox checked (`webhookId` string, `event` in the catalog,
/// `payload` an object), plus length and size caps the TS service lacked.
pub fn check(
	webhook_id: &str,
	event: &str,
	payload: &Map<String, Value>,
) -> Result<(), reloop_service::ApiError> {
	if webhook_id.is_empty() || utf16_len(webhook_id) > ID_MAX_LENGTH {
		return Err(invalid(
			"/webhookId",
			format!("must be 1 to {ID_MAX_LENGTH} characters"),
		));
	}
	if !is_known_event(event) {
		return Err(invalid("/event", "Invalid event ID provided"));
	}
	// Serialized size; a map of JSON values always serializes.
	let size = serde_json::to_vec(payload).map_or(usize::MAX, |bytes| bytes.len());
	if size > MAX_TRIGGER_PAYLOAD_BYTES {
		return Err(invalid(
			"/payload",
			format!("must be at most {MAX_TRIGGER_PAYLOAD_BYTES} bytes as JSON"),
		));
	}
	Ok(())
}

impl SendTestEventBody {
	/// The session to send to. An empty string means none, as in TS
	/// (`if (listenerSessionId)`).
	pub fn listener(&self) -> Option<&str> {
		self.listener_session_id
			.as_deref()
			.filter(|id| !id.is_empty())
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignTestEventResponse {
	/// Target webhook URL
	pub url: String,
	/// Signed headers to include in client fetch
	#[schema(value_type = std::collections::HashMap<String, String>)]
	pub headers: Map<String, Value>,
	/// Webhook envelope payload (`{id, type, created_at, data, test: true}`)
	#[schema(value_type = Object)]
	pub body: Map<String, Value>,
	/// Exact serialized JSON string for HMAC signature
	pub raw_body: String,
}

impl From<SignedTestEvent> for SignTestEventResponse {
	fn from(signed: SignedTestEvent) -> Self {
		Self {
			url: signed.url,
			headers: signed.headers,
			body: signed.body,
			raw_body: signed.raw_body,
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum TestTarget {
	Endpoint,
	Listener,
}

/// Field order is the TS response's (`{target, url, headers, body, ...delivery}`).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SendTestEventResponse {
	pub target: TestTarget,
	/// Where the request was delivered
	pub url: String,
	/// Signed headers that were sent
	#[schema(value_type = std::collections::HashMap<String, String>)]
	pub headers: Map<String, Value>,
	/// Webhook envelope that was sent
	#[schema(value_type = Object)]
	pub body: Map<String, Value>,
	pub ok: bool,
	#[schema(value_type = Option<f64>)]
	pub response_status: Option<Number>,
	/// Always null for endpoint sends (the response body is not returned).
	/// For listener sends, the truncated body your local endpoint returned.
	pub response_body: Option<String>,
	#[schema(value_type = Option<f64>)]
	pub duration_ms: Option<Number>,
	/// Short, generic reason when the send failed
	pub error: Option<String>,
}

impl SendTestEventResponse {
	pub fn new(
		target: TestTarget,
		url: String,
		signed: SignedTestEvent,
		delivery: Delivery,
	) -> Self {
		Self {
			target,
			url,
			headers: signed.headers,
			body: signed.body,
			ok: delivery.ok,
			response_status: delivery.response_status,
			response_body: delivery.response_body,
			duration_ms: delivery.duration_ms,
			error: delivery.error,
		}
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn checks_ids_events_and_payload_size() {
		let empty = Map::new();
		assert!(check("wh_1", "email.sent", &empty).is_ok());
		assert!(
			check("wh_1", "domain.list", &empty).is_ok(),
			"legacy ids stay testable"
		);
		let err = check("wh_1", "nope", &empty).unwrap_err();
		assert_eq!(err.status, 422);
		assert_eq!(err.body.errors.unwrap()[0].path, "/event");
		assert_eq!(
			check("", "email.sent", &empty)
				.unwrap_err()
				.body
				.errors
				.unwrap()[0]
				.path,
			"/webhookId"
		);
		assert!(check(&"x".repeat(256), "email.sent", &empty).is_err());
		let Value::Object(big) = json!({"blob": "x".repeat(MAX_TRIGGER_PAYLOAD_BYTES)}) else {
			unreachable!()
		};
		assert_eq!(
			check("wh_1", "email.sent", &big)
				.unwrap_err()
				.body
				.errors
				.unwrap()[0]
				.path,
			"/payload"
		);
	}

	#[test]
	fn empty_listener_session_means_endpoint() {
		let body: SendTestEventBody = serde_json::from_value(
			json!({"webhookId": "wh", "event": "email.sent", "payload": {}, "listenerSessionId": ""}),
		)
		.unwrap();
		assert_eq!(body.listener(), None);
		let body: SendTestEventBody = serde_json::from_value(
			json!({"webhookId": "wh", "event": "email.sent", "payload": {}}),
		)
		.unwrap();
		assert_eq!(body.listener(), None);
	}

	#[test]
	fn send_response_keeps_the_ts_field_order() {
		let response = SendTestEventResponse {
			target: TestTarget::Endpoint,
			url: "https://x".into(),
			headers: Map::new(),
			body: Map::new(),
			ok: false,
			response_status: None,
			response_body: None,
			duration_ms: Some(3.into()),
			error: Some("e".into()),
		};
		assert_eq!(
			serde_json::to_string(&response).unwrap(),
			r#"{"target":"endpoint","url":"https://x","headers":{},"body":{},"ok":false,"responseStatus":null,"responseBody":null,"durationMs":3,"error":"e"}"#
		);
	}
}
