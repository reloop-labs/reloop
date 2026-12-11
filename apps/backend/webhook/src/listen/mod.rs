//! Relay for `reloop webhooks listen` (TS `listen.store.ts`).
//!
//! The CLI holds an SSE stream open on one webhook replica. Whichever replica
//! handles "send test event" publishes to the session's NATS subject; the
//! replica holding the stream pushes it down. The CLI forwards the request to
//! its local URL and POSTs the result back (to any replica), which publishes
//! it on the per-delivery result subject the sender is waiting on.
//!
//! Redis only tracks which sessions are online ([`store`]), so the dashboard
//! can list them and a sender can check a session exists. Subjects, Redis
//! keys and JSON are the TypeScript ones, so Bun and Rust replicas relay for
//! each other during a rollout.

pub mod relay;
pub mod store;

use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use reloop_service::bus::is_valid_subject_token;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Number, Value};

/// Presence TTL; refreshed by the stream heartbeat.
pub const LISTEN_SESSION_TTL_SECONDS: u64 = 45;
/// Stream heartbeat (`LISTEN_HEARTBEAT_MS`); also how often presence is
/// refreshed.
pub const LISTEN_HEARTBEAT: Duration = reloop_service::sse::HEARTBEAT;
/// How long the sender waits for the CLI's result (CLI forward timeout is 10 s).
pub const LISTEN_RESULT_TIMEOUT: Duration = Duration::from_secs(15);

/// Open listen streams per organization and per user, per replica.
pub const MAX_STREAMS_PER_ORGANIZATION: usize = 25;
pub const MAX_STREAMS_PER_USER: usize = 5;

/// The caps for [`crate::state::AppState::listen_streams`]:
/// `SseStreams::new(listen_stream_limits())`.
pub fn listen_stream_limits() -> reloop_service::sse::SseLimits {
	reloop_service::sse::SseLimits {
		per_organization: MAX_STREAMS_PER_ORGANIZATION,
		per_user: MAX_STREAMS_PER_USER,
	}
}

pub const SESSION_ID_PREFIX: &str = "wls_";
pub const DELIVERY_ID_PREFIX: &str = "wltd_";

/// `wls_<cuid2>`.
pub fn new_session_id() -> String {
	format!("{SESSION_ID_PREFIX}{}", cuid2::create_id())
}

/// `wltd_<cuid2>`.
pub fn new_delivery_id() -> String {
	format!("{DELIVERY_ID_PREFIX}{}", cuid2::create_id())
}

/// `<prefix><cuid2>`: lowercase letters and digits after the prefix, as both
/// runtimes generate them. Anything else is refused before it reaches a NATS
/// subject or a Redis key, so a caller cannot use `*`, `>` or `.` to widen a
/// subscription or address another session's subject.
fn is_valid_id(id: &str, prefix: &str) -> bool {
	id.strip_prefix(prefix).is_some_and(|rest| {
		!rest.is_empty()
			&& rest.len() <= 64
			&& rest
				.bytes()
				.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
	}) && is_valid_subject_token(id)
}

pub fn is_valid_session_id(id: &str) -> bool {
	is_valid_id(id, SESSION_ID_PREFIX)
}

pub fn is_valid_delivery_id(id: &str) -> bool {
	is_valid_id(id, DELIVERY_ID_PREFIX)
}

/// `webhook.listen.<session>.event`. Callers validate `session_id` first.
pub fn event_subject(session_id: &str) -> String {
	format!("webhook.listen.{session_id}.event")
}

/// `webhook.listen.<session>.result.<deliveryId>`. Callers validate both
/// ids first.
pub fn result_subject(session_id: &str, delivery_id: &str) -> String {
	format!("webhook.listen.{session_id}.result.{delivery_id}")
}

/// 503 when NATS cannot be reached, so no session can be relayed to.
pub fn relay_unavailable(error: anyhow::Error) -> reloop_service::ApiError {
	tracing::error!(error = %format!("{error:#}"), "Listen relay unavailable");
	reloop_service::ApiError::new(503, "Listener relay unavailable")
		.why("Reloop could not reach the relay that connects to `reloop webhooks listen` sessions.")
		.fix("Retry in a few seconds.")
}

/// `Date.toISOString()` for now.
pub fn now_iso() -> String {
	Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// One online `listen` session, as stored in Redis (TS `ListenSession`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenSession {
	pub session_id: String,
	pub organization_id: String,
	pub user_id: String,
	pub forward_to: Option<String>,
	pub client: Option<String>,
	pub connected_at: String,
	/// The API key that opened the stream: `Some(None)` for a session or
	/// OAuth caller, `None` when the field is absent (sessions written by a
	/// TypeScript replica, which only knew the user). TS readers ignore it.
	#[serde(
		default,
		skip_serializing_if = "Option::is_none",
		deserialize_with = "present"
	)]
	pub api_key_id: Option<Option<String>>,
}

/// Distinguishes `"apiKeyId": null` (present) from a missing field.
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
	Option::<String>::deserialize(d).map(Some)
}

impl ListenSession {
	/// Whether the caller is the one that opened this session: same
	/// organization, same user and, for sessions written by Rust, the same
	/// API key (or none for both). Results may only come from the owner,
	/// not from any member of the organization.
	pub fn is_owned_by(
		&self,
		organization_id: &str,
		user_id: &str,
		api_key_id: Option<&str>,
	) -> bool {
		self.organization_id == organization_id
			&& self.user_id == user_id
			&& match &self.api_key_id {
				None => true,
				Some(owner_key) => owner_key.as_deref() == api_key_id,
			}
	}
}

/// Pushed to the CLI as an SSE `webhook` event (TS `ListenEventMessage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenEventMessage {
	pub delivery_id: String,
	pub event_id: String,
	pub event_type: String,
	pub headers: Map<String, Value>,
	pub raw_body: String,
}

/// Reported back by the CLI after forwarding (TS `ListenResultMessage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenResultMessage {
	pub delivery_id: String,
	pub status: Option<Number>,
	pub body: Option<String>,
	/// Passed through as sent (the CLI may report fractional milliseconds).
	pub duration_ms: Number,
	pub error: Option<String>,
}

/// `str.slice(0, max)` in UTF-16 units, as the TS service truncates, but
/// never splitting a surrogate pair.
pub fn truncate_utf16(text: &str, max: usize) -> &str {
	let mut units = 0;
	for (index, c) in text.char_indices() {
		units += c.len_utf16();
		if units > max {
			return &text[..index];
		}
	}
	text
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn generated_ids_are_valid_and_subjects_match_ts() {
		let session = new_session_id();
		let delivery = new_delivery_id();
		assert!(is_valid_session_id(&session), "{session}");
		assert!(is_valid_delivery_id(&delivery), "{delivery}");
		assert_eq!(event_subject("wls_abc"), "webhook.listen.wls_abc.event");
		assert_eq!(
			result_subject("wls_abc", "wltd_def"),
			"webhook.listen.wls_abc.result.wltd_def"
		);
	}

	#[test]
	fn ids_that_could_widen_or_redirect_a_subject_are_refused() {
		for bad in [
			"",
			"wls_",
			"wls_*",
			"wls_>",
			"wls_a.b",
			"wls_abc.event",
			"wls_ABC",
			"wls_a b",
			"wls_a\r\nPUB x",
			"wltd_abc",
			"abc",
			"*",
			">",
			&format!("wls_{}", "a".repeat(65)),
		] {
			assert!(!is_valid_session_id(bad), "{bad:?}");
		}
		for bad in [
			"wltd_*", "wltd_>", "wltd_a.b", "wls_abc", "wltd_", "wltd_a-b",
		] {
			assert!(!is_valid_delivery_id(bad), "{bad:?}");
		}
		assert!(is_valid_session_id("wls_k3j4h5g6f7d8s9a0q1w2e3r4"));
	}

	#[test]
	fn session_json_matches_ts_and_reads_ts_sessions() {
		let session = ListenSession {
			session_id: "wls_1".into(),
			organization_id: "org_1".into(),
			user_id: "user_1".into(),
			forward_to: Some("http://localhost:3000/hook".into()),
			client: None,
			connected_at: "2026-01-01T00:00:00.000Z".into(),
			api_key_id: Some(None),
		};
		assert_eq!(
			serde_json::to_string(&session).unwrap(),
			r#"{"sessionId":"wls_1","organizationId":"org_1","userId":"user_1","forwardTo":"http://localhost:3000/hook","client":null,"connectedAt":"2026-01-01T00:00:00.000Z","apiKeyId":null}"#
		);
		// Written by the TS service: no apiKeyId.
		let ts: ListenSession = serde_json::from_value(json!({
			"sessionId": "wls_1",
			"organizationId": "org_1",
			"userId": "user_1",
			"forwardTo": null,
			"client": "reloop-cli/1.0",
			"connectedAt": "2026-01-01T00:00:00.000Z",
		}))
		.unwrap();
		assert_eq!(ts.api_key_id, None);
		let with_key: ListenSession = serde_json::from_str(
			&serde_json::to_string(&ListenSession {
				api_key_id: Some(Some("key_1".into())),
				..ts.clone()
			})
			.unwrap(),
		)
		.unwrap();
		assert_eq!(with_key.api_key_id, Some(Some("key_1".into())));
	}

	#[test]
	fn only_the_owner_owns_a_session() {
		let session = ListenSession {
			session_id: "wls_1".into(),
			organization_id: "org_1".into(),
			user_id: "user_1".into(),
			forward_to: None,
			client: None,
			connected_at: now_iso(),
			api_key_id: Some(Some("key_1".into())),
		};
		assert!(session.is_owned_by("org_1", "user_1", Some("key_1")));
		// Same org, another member.
		assert!(!session.is_owned_by("org_1", "user_2", Some("key_1")));
		// Same user, another key or their dashboard session.
		assert!(!session.is_owned_by("org_1", "user_1", Some("key_2")));
		assert!(!session.is_owned_by("org_1", "user_1", None));
		// Another org.
		assert!(!session.is_owned_by("org_2", "user_1", Some("key_1")));

		let dashboard = ListenSession {
			api_key_id: Some(None),
			..session.clone()
		};
		assert!(dashboard.is_owned_by("org_1", "user_1", None));
		assert!(!dashboard.is_owned_by("org_1", "user_1", Some("key_1")));

		// A TS-written session only names the user.
		let legacy = ListenSession {
			api_key_id: None,
			..session
		};
		assert!(legacy.is_owned_by("org_1", "user_1", Some("any")));
		assert!(!legacy.is_owned_by("org_1", "user_2", None));
	}

	#[test]
	fn result_message_round_trips_numbers_as_sent() {
		let raw =
			r#"{"deliveryId":"wltd_1","status":200,"body":"ok","durationMs":12.5,"error":null}"#;
		let message: ListenResultMessage = serde_json::from_str(raw).unwrap();
		assert_eq!(serde_json::to_string(&message).unwrap(), raw);
	}

	#[test]
	fn truncates_in_utf16_units_without_splitting_pairs() {
		assert_eq!(truncate_utf16("hello", 3), "hel");
		assert_eq!(truncate_utf16("hello", 10), "hello");
		assert_eq!(truncate_utf16("a😀b", 2), "a");
		assert_eq!(truncate_utf16("a😀b", 3), "a😀");
		assert_eq!(truncate_utf16("éé", 1), "é");
	}
}
