//! KumoMTA delivery log records (`kumomta.event` on the bus,
//! `KumomtaLogRecordPayload` in `packages/bus/src/types.ts`): the parsing
//! every subscriber needs, so `logs`, `contacts` and later `credits` read a
//! record the same way.
//!
//! The record stays raw JSON. The TS subscribers read every field
//! optionally, so a missing or oddly typed field must never drop the message.
//!
//! **Trust.** Headers and meta travel with the message, so whoever builds the
//! message can set them. `X-Email-Log-ID` only says which `email_log` row to
//! look at; the organization and domain come from that row, and a record
//! whose `X-Org-ID` / `X-Domain-ID` contradict it is skipped
//! ([`KumoRecord::claims_match`]).

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgExecutor;

/// Kumo record `type`s. Anything else is ignored by every subscriber.
pub mod kind {
	pub const RECEPTION: &str = "Reception";
	pub const DELIVERY: &str = "Delivery";
	pub const BOUNCE: &str = "Bounce";
	pub const TRANSIENT_FAILURE: &str = "TransientFailure";
	pub const EXPIRATION: &str = "Expiration";
	pub const OOB: &str = "OOB";
	pub const FEEDBACK: &str = "Feedback";
	pub const ADMIN_BOUNCE: &str = "AdminBounce";
}

/// Header (or meta key) naming the `email_log` row the message belongs to.
pub const EMAIL_LOG_ID_HEADER: &str = "X-Email-Log-ID";
pub const ORG_ID_HEADER: &str = "X-Org-ID";
pub const DOMAIN_ID_HEADER: &str = "X-Domain-ID";

/// Over-quota signatures for delivery status and contact suppression. Keep
/// in sync with `smtp/policy/bounce_rewrite.lua`.
pub const OVER_QUOTA_PATTERNS: &[&str] = &[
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

/// The shorter list the reputation subscriber uses. It differed in TS too;
/// aligning them would change which deferrals count as bounces.
pub const REPUTATION_OVER_QUOTA_PATTERNS: &[&str] = &[
	"overquota",
	"over quota",
	"over-quota",
	"out of storage",
	"quota exceeded",
	"mailbox full",
];

/// `response.content` longer than this is not scanned for over-quota
/// signatures past this point (a bound on per-message work; real SMTP
/// replies are a few hundred bytes).
const MAX_SCANNED_RESPONSE_BYTES: usize = 8 * 1024;

/// A Kumo log record as raw JSON.
#[derive(Debug, Clone, Deserialize)]
#[serde(transparent)]
pub struct KumoRecord(pub Value);

impl KumoRecord {
	pub fn get(&self, key: &str) -> Option<&Value> {
		self.0.get(key)
	}

	/// `type` when it is a string.
	pub fn kind(&self) -> Option<&str> {
		self.str_field("type")
	}

	/// Kumo's message id (`msg:id()`), stored as `email_log.provider_message_id`.
	pub fn id(&self) -> Option<&str> {
		self.str_field("id")
	}

	/// `recipient` when it is a non-empty string.
	pub fn recipient(&self) -> Option<&str> {
		self.str_field("recipient").filter(|r| !r.is_empty())
	}

	fn str_field(&self, key: &str) -> Option<&str> {
		self.get(key).and_then(Value::as_str)
	}

	pub fn header(&self, name: &str) -> Option<&Value> {
		self.get("headers").and_then(|h| h.get(name))
	}

	pub fn meta(&self, name: &str) -> Option<&Value> {
		self.get("meta").and_then(|m| m.get(name))
	}

	pub fn response(&self, key: &str) -> Option<&Value> {
		self.get("response").and_then(|r| r.get(key))
	}

	/// `response.content` when it is a non-empty string.
	pub fn response_content(&self) -> Option<&str> {
		self.response("content")
			.and_then(Value::as_str)
			.filter(|s| !s.is_empty())
	}

	/// `X-Email-Log-ID` from the headers, else the meta. Empty or non-string
	/// values count as absent (the TS `a || b`).
	pub fn email_log_id_claim(&self) -> Option<&str> {
		fn non_empty(v: Option<&Value>) -> Option<&str> {
			v.and_then(Value::as_str).filter(|s| !s.is_empty())
		}
		non_empty(self.header(EMAIL_LOG_ID_HEADER))
			.or_else(|| non_empty(self.meta(EMAIL_LOG_ID_HEADER)))
	}

	/// Whether `X-Org-ID` and `X-Domain-ID`, in the headers and the meta,
	/// name the email's own organization and domain where present. Absent,
	/// null and empty agree; any other value (or type) disagrees.
	///
	/// The `email_log` row is the authority: skip a record that fails this.
	pub fn claims_match(&self, organization_id: &str, domain_id: &str) -> bool {
		self.claim_agrees(ORG_ID_HEADER, organization_id)
			&& self.claim_agrees(DOMAIN_ID_HEADER, domain_id)
	}

	/// [`Self::claims_match`] for the organization alone, for rows that have
	/// no domain to compare.
	pub fn org_claim_matches(&self, organization_id: &str) -> bool {
		self.claim_agrees(ORG_ID_HEADER, organization_id)
	}

	fn claim_agrees(&self, name: &str, expected: &str) -> bool {
		[self.header(name), self.meta(name)]
			.into_iter()
			.all(|claimed| match claimed {
				None | Some(Value::Null) => true,
				Some(Value::String(claimed)) => claimed.is_empty() || claimed == expected,
				Some(_) => false,
			})
	}

	fn content_matches(&self, patterns: &[&str]) -> bool {
		let Some(content) = self.response_content() else {
			return false;
		};
		let mut end = content.len().min(MAX_SCANNED_RESPONSE_BYTES);
		while !content.is_char_boundary(end) {
			end -= 1;
		}
		let haystack = content[..end].to_lowercase();
		patterns.iter().any(|p| haystack.contains(p))
	}

	/// `isOverQuotaEvent`: the reply says the mailbox is full.
	pub fn is_over_quota(&self) -> bool {
		self.content_matches(OVER_QUOTA_PATTERNS)
	}

	/// `isOverQuota` of the reputation subscriber (shorter list).
	pub fn is_over_quota_for_reputation(&self) -> bool {
		self.content_matches(REPUTATION_OVER_QUOTA_PATTERNS)
	}

	/// What the record means for the recipient's contact, if anything
	/// (`EVENT_ACTION_MAP` plus the over-quota override of the contacts
	/// subscriber).
	pub fn contact_outcome(&self) -> Option<ContactOutcome> {
		let kind = self.kind()?;
		if matches!(kind, kind::BOUNCE | kind::TRANSIENT_FAILURE) && self.is_over_quota() {
			return Some(ContactOutcome {
				deliverability: Deliverability::Bounced,
				suppression: Some(SuppressionReason::MailboxFull),
			});
		}
		Some(match kind {
			kind::DELIVERY => ContactOutcome {
				deliverability: Deliverability::Delivered,
				suppression: None,
			},
			kind::BOUNCE | kind::ADMIN_BOUNCE => ContactOutcome {
				deliverability: Deliverability::Bounced,
				suppression: Some(SuppressionReason::HardBounce),
			},
			kind::FEEDBACK => ContactOutcome {
				deliverability: Deliverability::Spam,
				suppression: Some(SuppressionReason::SpamComplaint),
			},
			_ => return None,
		})
	}

	/// Kumo's timestamp (seconds or ms since the epoch, or an ISO date
	/// string) at millisecond precision; `None` when absent or unparsable.
	pub fn timestamp(&self) -> Option<DateTime<Utc>> {
		parse_timestamp(self.get("timestamp"))
	}
}

/// `email_log` row a record is about: its `X-Email-Log-ID` claim, else the
/// email whose `provider_message_id` is Kumo's id. The claim is not checked
/// to exist; the caller loads the row (and skips the record when it is
/// missing or [`KumoRecord::claims_match`] fails).
pub async fn resolve_email_log_id<'c>(
	db: impl PgExecutor<'c>,
	record: &KumoRecord,
) -> sqlx::Result<Option<String>> {
	if let Some(id) = record.email_log_id_claim() {
		return Ok(Some(id.to_string()));
	}
	let Some(kumo_id) = record.id().filter(|id| !id.is_empty()) else {
		return Ok(None);
	};
	sqlx::query_scalar("SELECT id FROM email_log WHERE provider_message_id = $1 LIMIT 1")
		.bind(kumo_id)
		.fetch_optional(db)
		.await
}

/// `contact.deliverability_updated`'s `deliverability`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deliverability {
	Delivered,
	Bounced,
	Spam,
}

impl Deliverability {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Delivered => "delivered",
			Self::Bounced => "bounced",
			Self::Spam => "spam",
		}
	}
}

/// The `suppression_reason` enum (set by the system only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuppressionReason {
	HardBounce,
	SpamComplaint,
	MailboxFull,
}

impl SuppressionReason {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::HardBounce => "hard_bounce",
			Self::SpamComplaint => "spam_complaint",
			Self::MailboxFull => "mailbox_full",
		}
	}
}

/// What one record does to its recipient's contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContactOutcome {
	pub deliverability: Deliverability,
	/// Suppress (`status = blocked`) with this reason, only while the
	/// contact is still `subscribed`.
	pub suppression: Option<SuppressionReason>,
}

/// Max magnitude of a JS `Date` in ms.
const MAX_JS_DATE_MS: f64 = 8.64e15;

/// Kumo timestamps: numbers below 1e12 are seconds, others ms; strings are
/// parsed like `new Date(string)` for the ISO shapes Kumo writes.
pub fn parse_timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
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

fn truncate_ms(at: DateTime<Utc>) -> DateTime<Utc> {
	DateTime::from_timestamp_millis(at.timestamp_millis()).unwrap_or(at)
}

/// Date-only strings are UTC; date-times without an offset are local time,
/// which is UTC in the service containers.
fn parse_date_string(s: &str) -> Option<DateTime<Utc>> {
	let s = s.trim();
	if s.len() > 64 {
		return None;
	}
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
	use serde_json::json;

	use super::*;

	fn record(value: Value) -> KumoRecord {
		KumoRecord(value)
	}

	#[test]
	fn deserializes_any_json() {
		let r: KumoRecord = serde_json::from_str(r#"{"type":5,"recipient":null}"#).unwrap();
		assert_eq!(r.kind(), None);
		assert_eq!(r.recipient(), None);
		let r: KumoRecord = serde_json::from_str("[]").unwrap();
		assert_eq!(r.kind(), None);
		assert_eq!(r.contact_outcome(), None);
	}

	#[test]
	fn org_and_domain_claims_must_match_the_email_row() {
		let claims = |headers: Value, meta: Value| {
			record(json!({ "headers": headers, "meta": meta })).claims_match("org_1", "dom_1")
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
		assert!(!claims(json!({ "X-Org-ID": "org_victim" }), json!({})));
		assert!(!claims(json!({}), json!({ "X-Domain-ID": "dom_victim" })));
		assert!(!claims(
			json!({ "X-Org-ID": "org_1" }),
			json!({ "X-Org-ID": "org_victim" })
		));
		assert!(!claims(json!({ "X-Org-ID": 1 }), json!({})));
		let r = record(json!({ "headers": { "X-Org-ID": "org_1", "X-Domain-ID": "other" } }));
		assert!(r.org_claim_matches("org_1"));
		assert!(!r.org_claim_matches("org_2"));
	}

	#[test]
	fn email_log_id_from_headers_then_meta() {
		let r = record(
			json!({ "headers": { "X-Email-Log-ID": "" }, "meta": { "X-Email-Log-ID": "eml_1" } }),
		);
		assert_eq!(r.email_log_id_claim(), Some("eml_1"));
		let r = record(
			json!({ "headers": { "X-Email-Log-ID": "eml_h" }, "meta": { "X-Email-Log-ID": "eml_m" } }),
		);
		assert_eq!(r.email_log_id_claim(), Some("eml_h"));
		assert_eq!(
			record(json!({ "headers": { "X-Email-Log-ID": 7 } })).email_log_id_claim(),
			None
		);
		assert_eq!(record(json!({})).email_log_id_claim(), None);
	}

	#[test]
	fn contact_outcomes_match_the_ts_subscriber() {
		let outcome = |value: Value| record(value).contact_outcome();
		let full = json!({ "content": "452 4.2.2 The email account is OverQuotaTemp" });
		assert_eq!(
			outcome(json!({ "type": "Delivery" })),
			Some(ContactOutcome {
				deliverability: Deliverability::Delivered,
				suppression: None
			})
		);
		for kind in ["Bounce", "AdminBounce"] {
			assert_eq!(
				outcome(json!({ "type": kind })).unwrap().suppression,
				Some(SuppressionReason::HardBounce)
			);
		}
		assert_eq!(
			outcome(json!({ "type": "Feedback" })),
			Some(ContactOutcome {
				deliverability: Deliverability::Spam,
				suppression: Some(SuppressionReason::SpamComplaint)
			})
		);
		for kind in ["Bounce", "TransientFailure"] {
			assert_eq!(
				outcome(json!({ "type": kind, "response": full })),
				Some(ContactOutcome {
					deliverability: Deliverability::Bounced,
					suppression: Some(SuppressionReason::MailboxFull)
				}),
				"{kind}"
			);
		}
		// AdminBounce is not rewritten to mailbox_full, as in TS.
		assert_eq!(
			outcome(json!({ "type": "AdminBounce", "response": full }))
				.unwrap()
				.suppression,
			Some(SuppressionReason::HardBounce)
		);
		for kind in [
			"Reception",
			"Expiration",
			"OOB",
			"TransientFailure",
			"Rejection",
		] {
			assert_eq!(outcome(json!({ "type": kind })), None, "{kind}");
		}
		assert_eq!(outcome(json!({})), None);
	}

	#[test]
	fn over_quota_lists_differ_like_ts() {
		let full = record(json!({ "response": { "content": "452 4.2.2 Mailbox FULL" } }));
		assert!(full.is_over_quota());
		assert!(full.is_over_quota_for_reputation());
		let storage = record(json!({ "response": { "content": "insufficient storage" } }));
		assert!(storage.is_over_quota());
		assert!(!storage.is_over_quota_for_reputation());
		assert!(!record(json!({ "response": { "content": "" } })).is_over_quota());
		assert!(!record(json!({})).is_over_quota());
		assert!(!record(json!({ "response": { "content": 5 } })).is_over_quota());
	}

	#[test]
	fn huge_responses_are_scanned_only_up_to_the_bound() {
		let mut content = "é".repeat(MAX_SCANNED_RESPONSE_BYTES);
		content.push_str("mailbox full");
		assert!(!record(json!({ "response": { "content": content } })).is_over_quota());
		let content = format!("mailbox full{}", "x".repeat(1 << 20));
		assert!(record(json!({ "response": { "content": content } })).is_over_quota());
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
		assert_eq!(record(json!({})).timestamp(), None);
	}
}
