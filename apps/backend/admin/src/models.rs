//! Request and response types shared by several route groups, and the JSON
//! timestamp format. A type only one group uses lives in that group's folder
//! (`routes/<group>/models.rs`), so groups can be ported side by side.
//!
//! Field names are camelCase (`#[serde(rename_all = "camelCase")]`) so the
//! JSON matches the TS service byte for byte.

use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use utoipa::ToSchema;

/// `Date.toISOString()` for a `timestamp` column (UTC, no zone):
/// `2026-12-15T09:30:00.123Z`.
pub fn iso(value: &NaiveDateTime) -> String {
	value.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `#[serde(serialize_with = "crate::models::ts")]` on a `NaiveDateTime`.
pub fn ts<S: Serializer>(value: &NaiveDateTime, serializer: S) -> Result<S::Ok, S::Error> {
	serializer.serialize_str(&iso(value))
}

/// `#[serde(serialize_with = "crate::models::ts_opt")]` on an
/// `Option<NaiveDateTime>` (`null` when absent).
pub fn ts_opt<S: Serializer>(
	value: &Option<NaiveDateTime>,
	serializer: S,
) -> Result<S::Ok, S::Error> {
	match value {
		Some(value) => serializer.serialize_str(&iso(value)),
		None => serializer.serialize_none(),
	}
}

/// `Date.toISOString()` for a `timestamptz` column.
pub fn iso_utc(value: &DateTime<Utc>) -> String {
	value.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `#[serde(serialize_with = "crate::models::ts_utc")]` on a `DateTime<Utc>`.
pub fn ts_utc<S: Serializer>(value: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
	serializer.serialize_str(&iso_utc(value))
}

/// `#[serde(serialize_with = "crate::models::ts_utc_opt")]` on an
/// `Option<DateTime<Utc>>` (`null` when absent).
pub fn ts_utc_opt<S: Serializer>(
	value: &Option<DateTime<Utc>>,
	serializer: S,
) -> Result<S::Ok, S::Error> {
	match value {
		Some(value) => serializer.serialize_str(&iso_utc(value)),
		None => serializer.serialize_none(),
	}
}

/// `#[serde(default, deserialize_with = "crate::models::present")]` on an
/// `Option<Option<String>>`: `Some(None)` for an explicit `null`, `None`
/// when the key is absent.
pub fn present<'de, D: Deserializer<'de>>(
	deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
	Option::<String>::deserialize(deserializer).map(Some)
}

/// `AdminModel.successResponse` (domains, organizations, users).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SuccessResponse {
	pub success: bool,
}

impl SuccessResponse {
	pub const OK: Self = Self { success: true };
}

/// `AdminModel.suspectSeverity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SuspectSeverity {
	Low,
	Medium,
	High,
	Critical,
}

/// `AdminModel.suspectCategory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SuspectCategory {
	Spam,
	Phishing,
	Fraud,
	Abuse,
	Other,
}

impl SuspectSeverity {
	/// `suspect_severity` as stored.
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Low => "low",
			Self::Medium => "medium",
			Self::High => "high",
			Self::Critical => "critical",
		}
	}
}

impl SuspectCategory {
	/// `suspect_category` as stored.
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Spam => "spam",
			Self::Phishing => "phishing",
			Self::Fraud => "fraud",
			Self::Abuse => "abuse",
			Self::Other => "other",
		}
	}
}

/// `AdminModel.updateSuspectBody`: `PATCH /v1/users/{userId}/suspect` and
/// `PATCH /v1/organizations/{organizationId}/suspect`. A JSON `null` and a
/// missing field both read as `None`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSuspectBody {
	pub is_suspect: bool,
	#[serde(default)]
	pub reason: Option<String>,
	#[serde(default)]
	pub severity: Option<SuspectSeverity>,
	#[serde(default)]
	pub category: Option<SuspectCategory>,
	#[serde(default)]
	pub flag_organizations: Option<bool>,
	#[serde(default)]
	pub flag_users: Option<bool>,
}

/// The suspect columns a change writes on a `user` or `organization` row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SuspectColumns<'a> {
	pub is_suspect: bool,
	pub reason: Option<&'a str>,
	pub severity: Option<&'static str>,
	pub category: Option<&'static str>,
}

impl UpdateSuspectBody {
	/// The details when flagging (`reason` falling back to
	/// `default_reason`, used when the flag spreads to members or
	/// organizations), all cleared when not.
	pub fn columns<'a>(&'a self, default_reason: Option<&'a str>) -> SuspectColumns<'a> {
		if !self.is_suspect {
			return SuspectColumns::default();
		}
		SuspectColumns {
			is_suspect: true,
			reason: self.reason.as_deref().or(default_reason),
			severity: self.severity.map(SuspectSeverity::as_str),
			category: self.category.map(SuspectCategory::as_str),
		}
	}
}

/// `AdminModel.emailAttachment`: attachment metadata stored on an
/// `email_log` row (organization detail and email detail).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailAttachment {
	pub id: String,
	pub filename: String,
	pub content_type: String,
	pub size: i64,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub storage_path: Option<String>,
	/// A stored `null` stays `null` in the response, as TS returned the
	/// stored JSON as is; an absent key stays absent.
	#[serde(
		default,
		deserialize_with = "present",
		skip_serializing_if = "Option::is_none"
	)]
	#[schema(value_type = Option<String>)]
	pub content_disposition: Option<Option<String>>,
	#[serde(
		default,
		deserialize_with = "present",
		skip_serializing_if = "Option::is_none"
	)]
	#[schema(value_type = Option<String>)]
	pub content_id: Option<Option<String>>,
}

/// `support_message.sender_role` (Postgres enum `support_sender_role`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "support_sender_role", rename_all = "lowercase")]
pub enum SenderRole {
	User,
	Admin,
}

/// `support_conversation.status` (Postgres enum
/// `support_conversation_status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "support_conversation_status", rename_all = "lowercase")]
pub enum ConversationStatus {
	Open,
	Closed,
}

/// `AdminModel.supportMessage`. Used by support, sending-ips
/// (`notify-owner` posts in the owner's thread) and the signup welcome.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SupportMessage {
	pub id: String,
	pub conversation_id: String,
	pub sender_user_id: String,
	pub sender_role: SenderRole,
	pub body: String,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	pub sender_name: Option<String>,
	pub sender_email: Option<String>,
	pub sender_image: Option<String>,
}

/// `senderUserId` of a platform admin's message as a customer sees it.
pub const SUPPORT_PERSONA_ID: &str = "support";

impl SupportMessage {
	/// The message as the viewer may see it. TS sent every sender's email,
	/// user id and avatar to the customer, so any new account learned a
	/// platform admin's address from the signup welcome. A customer now sees
	/// an admin's message from the support persona: first name only, no
	/// email, avatar or user id. Admins see the full record.
	pub fn for_viewer(mut self, is_platform_admin: bool) -> Self {
		if !is_platform_admin && self.sender_role == SenderRole::Admin {
			self.sender_user_id = SUPPORT_PERSONA_ID.to_string();
			self.sender_name = self
				.sender_name
				.as_deref()
				.and_then(|name| name.split_whitespace().next())
				.map(str::to_string);
			self.sender_email = None;
			self.sender_image = None;
		}
		self
	}
}

/// `AdminModel.supportConversation`. `unread_count` is from the viewer's
/// side (admin or customer), so a conversation is built once per audience.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SupportConversation {
	pub id: String,
	pub user_id: String,
	pub organization_id: Option<String>,
	pub status: ConversationStatus,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub last_message_at: NaiveDateTime,
	pub last_message_preview: Option<String>,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub updated_at: NaiveDateTime,
	pub user_name: Option<String>,
	pub user_email: Option<String>,
	pub user_image: Option<String>,
	#[serde(serialize_with = "ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub user_last_read_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub admin_last_read_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub customer_last_active_at: Option<NaiveDateTime>,
	pub unread_count: i64,
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;
	use serde_json::json;

	use super::*;

	#[test]
	fn suspect_columns_keep_details_only_when_flagging() {
		let flag: UpdateSuspectBody = serde_json::from_value(
			json!({ "isSuspect": true, "severity": "high", "category": "spam" }),
		)
		.unwrap();
		let columns = flag.columns(Some("Flagged via suspected organization (Acme)"));
		assert_eq!(
			columns,
			SuspectColumns {
				is_suspect: true,
				reason: Some("Flagged via suspected organization (Acme)"),
				severity: Some("high"),
				category: Some("spam"),
			}
		);

		let own: UpdateSuspectBody =
			serde_json::from_value(json!({ "isSuspect": true, "reason": "bulk spam" })).unwrap();
		assert_eq!(own.columns(Some("x")).reason, Some("bulk spam"));
		assert_eq!(own.columns(None).severity, None);

		let clear: UpdateSuspectBody = serde_json::from_value(
			json!({ "isSuspect": false, "reason": "ignored", "severity": "low" }),
		)
		.unwrap();
		assert_eq!(clear.columns(Some("x")), SuspectColumns::default());
	}
	#[test]
	fn timestamps_match_to_iso_string() {
		let at = NaiveDate::from_ymd_opt(2026, 12, 15)
			.unwrap()
			.and_hms_milli_opt(9, 30, 0, 123)
			.unwrap();
		assert_eq!(iso(&at), "2026-12-15T09:30:00.123Z");
		let message = SupportMessage {
			id: "m".into(),
			conversation_id: "c".into(),
			sender_user_id: "u".into(),
			sender_role: SenderRole::Admin,
			body: "hi".into(),
			created_at: at,
			sender_name: None,
			sender_email: None,
			sender_image: None,
		};
		assert_eq!(
			serde_json::to_value(&message).unwrap(),
			json!({
				"id": "m", "conversationId": "c", "senderUserId": "u",
				"senderRole": "admin", "body": "hi",
				"createdAt": "2026-12-15T09:30:00.123Z",
				"senderName": null, "senderEmail": null, "senderImage": null
			})
		);
	}

	#[test]
	fn suspect_body_accepts_nulls_and_missing_fields() {
		let body: UpdateSuspectBody = serde_json::from_value(json!({
			"isSuspect": true, "reason": null, "severity": "high"
		}))
		.unwrap();
		assert!(body.is_suspect);
		assert_eq!(body.reason, None);
		assert_eq!(body.severity, Some(SuspectSeverity::High));
		assert_eq!(body.category, None);
		assert!(
			serde_json::from_value::<UpdateSuspectBody>(
				json!({ "isSuspect": true, "severity": "extreme" })
			)
			.is_err()
		);
	}

	#[test]
	fn customers_see_admin_messages_from_the_support_persona() {
		let admin = SupportMessage {
			id: "m".into(),
			conversation_id: "c".into(),
			sender_user_id: "admin_1".into(),
			sender_role: SenderRole::Admin,
			body: "Welcome".into(),
			created_at: NaiveDateTime::default(),
			sender_name: Some("Darsh Patel".into()),
			sender_email: Some("founder@reloop.sh".into()),
			sender_image: Some("https://img/x.png".into()),
		};
		let seen = admin.clone().for_viewer(false);
		assert_eq!(seen.sender_user_id, SUPPORT_PERSONA_ID);
		assert_eq!(seen.sender_name.as_deref(), Some("Darsh"));
		assert_eq!(seen.sender_email, None);
		assert_eq!(seen.sender_image, None);
		assert_eq!(seen.body, "Welcome");
		// Admins keep the full record.
		let full = admin.clone().for_viewer(true);
		assert_eq!(full.sender_email.as_deref(), Some("founder@reloop.sh"));
		assert_eq!(full.sender_user_id, "admin_1");
		// A customer's own message is untouched.
		let mut own = admin;
		own.sender_role = SenderRole::User;
		assert_eq!(own.clone().for_viewer(false).sender_email, own.sender_email);
	}

	#[test]
	fn stored_null_attachment_fields_stay_null() {
		let stored: EmailAttachment = serde_json::from_value(json!({
			"id": "a", "filename": "f", "contentType": "text/plain", "size": 1,
			"contentDisposition": null, "contentId": null
		}))
		.unwrap();
		assert_eq!(stored.content_id, Some(None));
		assert_eq!(
			serde_json::to_value(&stored).unwrap(),
			json!({
				"id": "a", "filename": "f", "contentType": "text/plain", "size": 1,
				"contentDisposition": null, "contentId": null
			})
		);
		let absent: EmailAttachment = serde_json::from_value(
			json!({ "id": "a", "filename": "f", "contentType": "text/plain", "size": 1, "contentId": "x" }),
		)
		.unwrap();
		assert_eq!(absent.content_disposition, None);
		assert_eq!(
			serde_json::to_value(&absent).unwrap(),
			json!({ "id": "a", "filename": "f", "contentType": "text/plain", "size": 1, "contentId": "x" })
		);
	}

	#[test]
	fn attachments_omit_absent_optional_fields() {
		let attachment = EmailAttachment {
			id: "a".into(),
			filename: "f.pdf".into(),
			content_type: "application/pdf".into(),
			size: 3,
			storage_path: None,
			content_disposition: Some(None),
			content_id: None,
		};
		assert_eq!(
			serde_json::to_value(&attachment).unwrap(),
			json!({ "id": "a", "filename": "f.pdf", "contentType": "application/pdf", "size": 3, "contentDisposition": null })
		);
	}
}
