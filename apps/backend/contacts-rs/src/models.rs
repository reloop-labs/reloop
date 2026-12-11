//! Shapes every route module shares: the `contact` row, its enums, ids and
//! timestamps. Response bodies of one endpoint stay in its route module.

use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// `contact_status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "contact_status", rename_all = "snake_case")]
pub enum ContactStatus {
	Subscribed,
	Unsubscribed,
	Blocked,
}

impl ContactStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Subscribed => "subscribed",
			Self::Unsubscribed => "unsubscribed",
			Self::Blocked => "blocked",
		}
	}
}

/// `suppression_reason`: set by the system only (bounces, full mailboxes,
/// spam complaints). A blocked contact without one was suppressed by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "suppression_reason", rename_all = "snake_case")]
pub enum SuppressionReason {
	HardBounce,
	SpamComplaint,
	MailboxFull,
}

impl From<reloop_service::kumomta::SuppressionReason> for SuppressionReason {
	fn from(reason: reloop_service::kumomta::SuppressionReason) -> Self {
		use reloop_service::kumomta::SuppressionReason as Kumo;
		match reason {
			Kumo::HardBounce => Self::HardBounce,
			Kumo::SpamComplaint => Self::SpamComplaint,
			Kumo::MailboxFull => Self::MailboxFull,
		}
	}
}

/// `getSuppressionSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SuppressionSource {
	System,
	Manual,
}

/// A `contact` row (every column).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ContactRow {
	pub id: String,
	pub email: String,
	pub status: ContactStatus,
	pub organization_id: String,
	pub user_id: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	pub suppression_reason: Option<SuppressionReason>,
	pub suppressed_at: Option<NaiveDateTime>,
	pub suppression_note: Option<String>,
	pub unsuppressed_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
	pub deleted_at: Option<NaiveDateTime>,
}

impl ContactRow {
	pub fn suppression_source(&self) -> Option<SuppressionSource> {
		if self.suppression_reason.is_some() {
			Some(SuppressionSource::System)
		} else if self.status == ContactStatus::Blocked {
			Some(SuppressionSource::Manual)
		} else {
			None
		}
	}
}

/// Every `contact` column, for `SELECT` and `RETURNING` lists.
pub const CONTACT_COLUMNS: &str = "id, email, status, organization_id, user_id, first_name, last_name, \
	suppression_reason, suppressed_at, suppression_note, unsuppressed_at, created_at, updated_at, deleted_at";

/// drizzle's `$defaultFn` ids.
pub mod ids {
	pub fn contact() -> String {
		format!("con_{}", cuid2::create_id())
	}
	pub fn property() -> String {
		format!("cp_{}", cuid2::create_id())
	}
	pub fn property_value() -> String {
		format!("cpv_{}", cuid2::create_id())
	}
}

/// `Date#toISOString` of a `timestamp` column (UTC wall time).
pub fn iso(at: NaiveDateTime) -> String {
	at.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Optional [`iso`], `null` when absent.
pub fn iso_opt(at: Option<NaiveDateTime>) -> Option<String> {
	at.map(iso)
}

/// Now at millisecond precision, as a JS `Date` wrote it.
pub fn now_millis() -> NaiveDateTime {
	let now = Utc::now();
	DateTime::from_timestamp_millis(now.timestamp_millis())
		.unwrap_or(now)
		.naive_utc()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn timestamps_match_to_iso_string() {
		let at = DateTime::from_timestamp_millis(1_700_000_000_123)
			.unwrap()
			.naive_utc();
		assert_eq!(iso(at), "2023-11-14T22:13:20.123Z");
		assert_eq!(
			now_millis().and_utc().timestamp_subsec_nanos() % 1_000_000,
			0
		);
	}

	#[test]
	fn enums_serialize_like_the_db() {
		assert_eq!(
			serde_json::to_string(&ContactStatus::Unsubscribed).unwrap(),
			"\"unsubscribed\""
		);
		assert_eq!(
			serde_json::to_string(&SuppressionReason::MailboxFull).unwrap(),
			"\"mailbox_full\""
		);
		for reason in [
			reloop_service::kumomta::SuppressionReason::HardBounce,
			reloop_service::kumomta::SuppressionReason::SpamComplaint,
			reloop_service::kumomta::SuppressionReason::MailboxFull,
		] {
			let ours = SuppressionReason::from(reason);
			assert_eq!(serde_json::to_value(ours).unwrap(), reason.as_str());
		}
	}

	#[test]
	fn ids_have_the_ts_prefixes() {
		assert!(ids::contact().starts_with("con_"));
		assert!(ids::property().starts_with("cp_"));
		assert!(ids::property_value().starts_with("cpv_"));
	}
}
