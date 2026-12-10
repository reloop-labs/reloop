//! A Kumo delivery log record (`KumomtaLogRecordPayload` in
//! `packages/bus/src/types.ts`) and the pure mapping both Kumo subscribers
//! share: record type to status and event, error text, event metadata and
//! the record's timestamp.

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
	email_status::{EmailStatus, EventType},
	js::{now_ms, or_null, template, truncate_ms, truthy},
};

/// The Kumo log record as raw JSON. Kept untyped so a missing or oddly typed
/// field never drops the message: TS read every field optionally.
#[derive(Debug, Clone, Deserialize)]
#[serde(transparent)]
pub struct KumomtaEvent(pub Value);

/// `EVENT_STATUS_MAP`: Kumo log type → `email_log.status`.
pub fn status_for(kumo_type: &str) -> Option<EmailStatus> {
	Some(match kumo_type {
		"Reception" => EmailStatus::Sent,
		"Delivery" => EmailStatus::Delivered,
		"Bounce" | "AdminBounce" | "OOB" => EmailStatus::Bounced,
		"Expiration" => EmailStatus::Failed,
		"Feedback" => EmailStatus::Spam,
		_ => return None,
	})
}

/// `EVENT_TYPE_MAP`: Kumo log type → `email_event.type`.
pub fn event_type_for(kumo_type: &str) -> Option<EventType> {
	Some(match kumo_type {
		"Reception" => EventType::Sent,
		"Delivery" => EventType::Delivered,
		"Bounce" | "AdminBounce" | "OOB" | "Expiration" => EventType::Bounced,
		"Feedback" => EventType::Complaint,
		"TransientFailure" => EventType::Deferred,
		_ => return None,
	})
}

/// Over-quota signatures for delivery status (keep in sync with
/// bounce_rewrite.lua and the contacts subscriber).
const KUMOMTA_OVER_QUOTA: &[&str] = &[
	"overquota",
	"over quota",
	"over-quota",
	"out of storage",
	"quota exceeded",
	"exceeded quota",
	"exceeded storage",
	"mailbox full",
	"mailbox over",
	"storage exceeded",
	"insufficient storage",
];

/// The shorter list reputation uses. It differed from the delivery list in
/// TS too; aligning them would change which deferrals count as bounces.
const REPUTATION_OVER_QUOTA: &[&str] = &[
	"overquota",
	"over quota",
	"over-quota",
	"out of storage",
	"quota exceeded",
	"mailbox full",
];

impl KumomtaEvent {
	pub fn get(&self, key: &str) -> Option<&Value> {
		self.0.get(key)
	}

	/// `event.type` when it is a string.
	pub fn kind(&self) -> Option<&str> {
		self.get("type").and_then(Value::as_str)
	}

	pub fn id(&self) -> Option<&str> {
		self.get("id").and_then(Value::as_str)
	}

	pub fn header(&self, name: &str) -> Option<&Value> {
		self.get("headers").and_then(|h| h.get(name))
	}

	pub fn meta(&self, name: &str) -> Option<&Value> {
		self.get("meta").and_then(|m| m.get(name))
	}

	/// Whether the record's `X-Org-ID` and `X-Domain-ID` (in its headers or
	/// meta), where present, name the email's own organization and domain.
	///
	/// They travel with the message, so whoever builds it could set them to
	/// make a bounce count against another organization's domain. The
	/// `email_log` row is the authority; a record that contradicts it is
	/// not trusted at all.
	pub fn claims_match(&self, organization_id: &str, domain_id: &str) -> bool {
		let agrees = |name: &str, expected: &str| {
			[self.header(name), self.meta(name)]
				.into_iter()
				.all(|claimed| match claimed {
					None | Some(Value::Null) => true,
					Some(Value::String(claimed)) => claimed.is_empty() || claimed == expected,
					Some(_) => false,
				})
		};
		agrees("X-Org-ID", organization_id) && agrees("X-Domain-ID", domain_id)
	}

	pub fn response(&self, key: &str) -> Option<&Value> {
		self.get("response").and_then(|r| r.get(key))
	}

	/// `event.response?.content` when it is a non-empty string.
	pub fn response_content(&self) -> Option<&str> {
		self.response("content")
			.and_then(Value::as_str)
			.filter(|s| !s.is_empty())
	}

	fn content_matches(&self, patterns: &[&str]) -> bool {
		let Some(content) = self.response_content() else {
			return false;
		};
		let haystack = content.to_lowercase();
		patterns.iter().any(|p| haystack.contains(p))
	}

	/// `isOverQuotaEvent` (kumomta subscriber).
	pub fn is_over_quota(&self) -> bool {
		self.content_matches(KUMOMTA_OVER_QUOTA)
	}

	/// `isOverQuota` (reputation subscriber).
	pub fn is_over_quota_for_reputation(&self) -> bool {
		self.content_matches(REPUTATION_OVER_QUOTA)
	}

	/// `formatErrorMessage`.
	pub fn format_error_message(&self) -> String {
		let mut parts = Vec::new();
		if let Some(class) = self
			.get("bounce_classification")
			.filter(|v| truthy(Some(v)))
		{
			parts.push(format!("Classification: {}", template(class)));
		}
		if let Some(code) = self.response("code").filter(|v| truthy(Some(v))) {
			parts.push(format!("SMTP {}", template(code)));
		}
		if let Some(content) = self.response_content() {
			parts.push(content.to_string());
		}
		if parts.is_empty() {
			"Unknown bounce reason".to_string()
		} else {
			parts.join(" — ")
		}
	}

	/// `buildEventMetadata`: the SMTP / Kumo response stored on
	/// `email_event.metadata`. Keys whose TS value is `undefined` (no
	/// `?? null`) are left out, as `JSON.stringify` drops them.
	pub fn event_metadata(&self) -> Value {
		let mut out = serde_json::Map::new();
		out.insert("source".into(), json!("kumomta"));
		if let Some(kind) = self.get("type") {
			out.insert("kumoType".into(), kind.clone());
		}
		if let Some(id) = self.get("id") {
			out.insert("kumoId".into(), id.clone());
		}
		for (key, field) in [
			("recipient", "recipient"),
			("sender", "sender"),
			("queue", "queue"),
			("site", "site"),
			("size", "size"),
			("bounceClassification", "bounce_classification"),
		] {
			out.insert(key.into(), or_null(self.get(field)));
		}
		let response = if truthy(self.get("response")) {
			json!({
				"code": or_null(self.response("code")),
				"content": or_null(self.response("content")),
				"enhancedCode": or_null(self.response("enhanced_code")),
				"command": or_null(self.response("command")),
			})
		} else {
			Value::Null
		};
		out.insert("response".into(), response);
		out.insert("timestamp".into(), or_null(self.get("timestamp")));
		Value::Object(out)
	}

	/// `eventTimestamp`: Kumo's timestamp (seconds or ms, or a date string),
	/// else now. Millisecond precision, like a JS `Date`.
	pub fn timestamp(&self) -> DateTime<Utc> {
		parse_timestamp(self.get("timestamp")).unwrap_or_else(now_ms)
	}
}

/// Max magnitude of a JS `Date` in ms.
const MAX_JS_DATE_MS: f64 = 8.64e15;

fn parse_timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
	match value? {
		Value::Number(n) => {
			let n = n.as_f64()?;
			let ms = if n < 1e12 { n * 1000.0 } else { n };
			if !ms.is_finite() || ms.abs() > MAX_JS_DATE_MS {
				return None;
			}
			DateTime::from_timestamp_millis(ms.trunc() as i64)
		}
		Value::String(s) => parse_date_string(s),
		_ => None,
	}
}

/// The ISO-8601 shapes `new Date(string)` accepts. Date-only strings are
/// UTC; date-times without an offset are local time, which is UTC in the
/// service containers.
fn parse_date_string(s: &str) -> Option<DateTime<Utc>> {
	let s = s.trim();
	if let Ok(at) = DateTime::parse_from_rfc3339(s) {
		return Some(truncate_ms(at.with_timezone(&Utc)));
	}
	if let Ok(at) = DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f%:z") {
		return Some(truncate_ms(at.with_timezone(&Utc)));
	}
	for format in [
		"%Y-%m-%dT%H:%M:%S%.f",
		"%Y-%m-%dT%H:%M",
		"%Y-%m-%d %H:%M:%S%.f",
	] {
		if let Ok(at) = NaiveDateTime::parse_from_str(s, format) {
			return Some(truncate_ms(at.and_utc()));
		}
	}
	NaiveDate::parse_from_str(s, "%Y-%m-%d")
		.ok()
		.and_then(|d| d.and_hms_opt(0, 0, 0))
		.map(|at| at.and_utc())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn event(value: Value) -> KumomtaEvent {
		KumomtaEvent(value)
	}

	#[test]
	fn org_and_domain_claims_must_match_the_email_row() {
		let claims = |headers: Value, meta: Value| {
			event(json!({ "headers": headers, "meta": meta })).claims_match("org_1", "dom_1")
		};
		assert!(claims(json!({}), json!({})));
		assert!(claims(
			json!({ "X-Org-ID": "org_1", "X-Domain-ID": "dom_1" }),
			json!({ "X-Org-ID": "" })
		));
		assert!(claims(
			json!({ "X-Org-ID": null }),
			json!({ "X-Domain-ID": "dom_1" })
		));
		// A forged organization or domain, in either place.
		assert!(!claims(json!({ "X-Org-ID": "org_victim" }), json!({})));
		assert!(!claims(json!({}), json!({ "X-Domain-ID": "dom_victim" })));
		assert!(!claims(
			json!({ "X-Org-ID": "org_1" }),
			json!({ "X-Org-ID": "org_victim" })
		));
		assert!(!claims(json!({ "X-Org-ID": 1 }), json!({})));
	}

	#[test]
	fn status_and_event_maps_match_ts() {
		let cases = [
			("Reception", Some("sent"), Some("sent")),
			("Delivery", Some("delivered"), Some("delivered")),
			("Bounce", Some("bounced"), Some("bounced")),
			("AdminBounce", Some("bounced"), Some("bounced")),
			("OOB", Some("bounced"), Some("bounced")),
			("Expiration", Some("failed"), Some("bounced")),
			("Feedback", Some("spam"), Some("complaint")),
			("TransientFailure", None, Some("deferred")),
			("Rejection", None, None),
			("SomethingNew", None, None),
		];
		for (kind, status, event_type) in cases {
			assert_eq!(status_for(kind).map(EmailStatus::as_str), status, "{kind}");
			assert_eq!(
				event_type_for(kind).map(EventType::as_str),
				event_type,
				"{kind}"
			);
		}
	}

	#[test]
	fn over_quota_lists_differ_like_ts() {
		let full = event(json!({ "response": { "content": "452 4.2.2 Mailbox FULL" } }));
		assert!(full.is_over_quota());
		assert!(full.is_over_quota_for_reputation());
		let storage = event(json!({ "response": { "content": "insufficient storage" } }));
		assert!(storage.is_over_quota());
		assert!(!storage.is_over_quota_for_reputation());
		assert!(!event(json!({ "response": { "content": "" } })).is_over_quota());
		assert!(!event(json!({})).is_over_quota());
		assert!(!event(json!({ "response": { "content": 5 } })).is_over_quota());
	}

	#[test]
	fn error_message_format() {
		let e = event(json!({
			"bounce_classification": "InvalidRecipient",
			"response": { "code": 550, "content": "5.1.1 user unknown" },
		}));
		assert_eq!(
			e.format_error_message(),
			"Classification: InvalidRecipient — SMTP 550 — 5.1.1 user unknown"
		);
		assert_eq!(
			event(json!({ "response": { "code": 0, "content": "" } })).format_error_message(),
			"Unknown bounce reason"
		);
		assert_eq!(
			event(json!({})).format_error_message(),
			"Unknown bounce reason"
		);
	}

	#[test]
	fn metadata_shape() {
		let e = event(json!({
			"type": "Bounce", "id": "kumo-1", "recipient": "a@b.c", "size": 10,
			"response": { "code": 550, "content": "no", "enhanced_code": { "class": 5, "subject": 1, "detail": 1 } },
			"timestamp": 1700000000,
		}));
		assert_eq!(
			e.event_metadata(),
			json!({
				"source": "kumomta", "kumoType": "Bounce", "kumoId": "kumo-1",
				"recipient": "a@b.c", "sender": null, "queue": null, "site": null, "size": 10,
				"bounceClassification": null,
				"response": { "code": 550, "content": "no", "enhancedCode": { "class": 5, "subject": 1, "detail": 1 }, "command": null },
				"timestamp": 1700000000,
			})
		);
		// Keys keep the TS object literal's order in the stored JSON.
		assert_eq!(
			e.event_metadata().to_string(),
			concat!(
				r#"{"source":"kumomta","kumoType":"Bounce","kumoId":"kumo-1","recipient":"a@b.c","#,
				r#""sender":null,"queue":null,"site":null,"size":10,"bounceClassification":null,"#,
				r#""response":{"code":550,"content":"no","enhancedCode":{"class":5,"subject":1,"detail":1},"command":null},"#,
				r#""timestamp":1700000000}"#
			)
		);
		// Missing type/id are omitted (undefined), missing response is null.
		assert_eq!(
			event(json!({})).event_metadata(),
			json!({
				"source": "kumomta", "recipient": null, "sender": null, "queue": null,
				"site": null, "size": null, "bounceClassification": null,
				"response": null, "timestamp": null,
			})
		);
	}

	#[test]
	fn timestamps_in_seconds_ms_or_strings() {
		let at = |v: Value| parse_timestamp(Some(&v)).map(|t| t.timestamp_millis());
		assert_eq!(at(json!(1_700_000_000)), Some(1_700_000_000_000));
		assert_eq!(at(json!(1_700_000_000.5)), Some(1_700_000_000_500));
		assert_eq!(at(json!(1_700_000_000_123_i64)), Some(1_700_000_000_123));
		assert_eq!(at(json!("2023-11-14T22:13:20Z")), Some(1_700_000_000_000));
		assert_eq!(
			at(json!("2023-11-14T22:13:20.123456Z")),
			Some(1_700_000_000_123)
		);
		assert_eq!(
			at(json!("2023-11-14T23:13:20+01:00")),
			Some(1_700_000_000_000)
		);
		assert_eq!(at(json!("2023-11-14")), Some(1_699_920_000_000));
		assert_eq!(at(json!("not a date")), None);
		assert_eq!(at(json!(1e300)), None);
		assert_eq!(at(json!(true)), None);
		// Falls back to now.
		let now = Utc::now().timestamp_millis();
		assert!(
			event(json!({ "timestamp": "garbage" }))
				.timestamp()
				.timestamp_millis()
				>= now
		);
		assert!(event(json!({})).timestamp().timestamp_millis() >= now);
	}
}
