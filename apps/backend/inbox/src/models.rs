//! Response pieces several groups share: timestamps and `MailModel.successResponse`.
//! A group's own bodies live in `routes/<group>/models.rs`.
//!
//! Elysia normalizes every response against its `response` schema: fields
//! come out in the schema's order and fields the schema does not list are
//! dropped (nested objects too); optional fields set to `undefined` are
//! omitted. So a Rust response struct lists exactly the 200 schema's fields,
//! in its order (`fixtures/ts-openapi.json` has every TS schema).

use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use serde::Serialize;
use utoipa::ToSchema;

/// `Date.toISOString()`: UTC with milliseconds and `Z`.
pub fn iso(at: &DateTime<Utc>) -> String {
	at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A `timestamp` (no time zone, UTC) column as `toISOString()`.
pub fn iso_naive(at: &NaiveDateTime) -> String {
	iso(&at.and_utc())
}

/// Now, truncated to milliseconds, for writing `timestamp` columns the way
/// drizzle wrote `new Date()` (including `$onUpdate` on `updated_at`).
pub fn now_millis() -> NaiveDateTime {
	let now = Utc::now().naive_utc();
	now.with_nanosecond_millis()
}

trait Millis {
	fn with_nanosecond_millis(self) -> Self;
}

impl Millis for NaiveDateTime {
	fn with_nanosecond_millis(self) -> Self {
		use chrono::Timelike;
		let nanos = self.nanosecond() / 1_000_000 * 1_000_000;
		self.with_nanosecond(nanos).unwrap_or(self)
	}
}

/// `MailModel.successResponse`, in schema order. Elysia dropped every other
/// field a controller returned (e.g. `displayName` / `quota` from
/// `PATCH /v1/mailboxes/{id}`).
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuccessResponse {
	pub success: bool,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub id: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub message: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub is_read: Option<bool>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub is_starred: Option<bool>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub is_spam: Option<bool>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub is_important: Option<bool>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub is_pinned: Option<bool>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub status: Option<String>,
	/// `t.Optional(t.Union([t.String(), t.Null(), t.Date()]))`: absent,
	/// `null` or a timestamp. `Some(None)` serializes `null`.
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<String>)]
	pub deleted_at: Option<Option<String>>,
}

impl SuccessResponse {
	/// `{ success: true }`.
	pub fn ok() -> Self {
		Self {
			success: true,
			..Self::default()
		}
	}

	/// `{ success: true, id }`.
	pub fn with_id(id: impl Into<String>) -> Self {
		Self {
			id: Some(id.into()),
			..Self::ok()
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn success_response_keeps_schema_order() {
		let body = SuccessResponse {
			status: Some("active".into()),
			deleted_at: Some(None),
			..SuccessResponse::with_id("mbx_1")
		};
		assert_eq!(
			serde_json::to_string(&body).unwrap(),
			r#"{"success":true,"id":"mbx_1","status":"active","deletedAt":null}"#
		);
		assert_eq!(
			serde_json::to_string(&SuccessResponse::ok()).unwrap(),
			r#"{"success":true}"#
		);
	}

	#[test]
	fn timestamps_are_iso_millis() {
		let at = DateTime::parse_from_rfc3339("2026-01-02T03:04:05.678912Z")
			.unwrap()
			.with_timezone(&Utc);
		assert_eq!(iso(&at), "2026-01-02T03:04:05.678Z");
		assert_eq!(
			now_millis().and_utc().timestamp_subsec_nanos() % 1_000_000,
			0
		);
	}
}
