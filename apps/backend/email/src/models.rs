//! Event payloads (`packages/bus/src/types.ts`) and database rows.
//!
//! Payloads are read leniently: every field is optional, unknown fields are
//! ignored, strings may arrive as numbers and numbers as strings. Other
//! services own these shapes and older publishers omit newer fields (e.g.
//! `purpose` on DNS records), so a handler checks what it really needs and
//! skips with a reason instead of the whole message failing to decode.

use chrono::NaiveDateTime;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// A string, or a number/bool written as text; `null` and other shapes are
/// `None`.
pub fn text<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
	Ok(match Value::deserialize(d)? {
		Value::String(s) => Some(s),
		Value::Number(n) => Some(n.to_string()),
		Value::Bool(b) => Some(b.to_string()),
		_ => None,
	})
}

/// A finite number, or a string holding one; anything else is `None`.
pub fn num<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
	Ok(match Value::deserialize(d)? {
		Value::Number(n) => n.as_f64(),
		Value::String(s) => s.trim().parse().ok(),
		_ => None,
	}
	.filter(|n: &f64| n.is_finite()))
}

pub fn flag<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
	Ok(match Value::deserialize(d)? {
		Value::Bool(b) => Some(b),
		Value::String(s) => Some(s == "true"),
		_ => None,
	})
}

/// A `T`, or `None` when the value does not decode as one.
pub fn lenient<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned>(
	d: D,
) -> Result<Option<T>, D::Error> {
	Ok(serde_json::from_value(Value::deserialize(d)?).ok())
}

/// A list of `T`; a non-array is empty and entries that do not decode are
/// dropped.
pub fn list<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned>(
	d: D,
) -> Result<Vec<T>, D::Error> {
	Ok(match Value::deserialize(d)? {
		Value::Array(items) => items
			.into_iter()
			.filter_map(|item| serde_json::from_value(item).ok())
			.collect(),
		_ => Vec::new(),
	})
}

/// The non-blank, trimmed value of an optional text field.
pub fn present(value: &Option<String>) -> Option<&str> {
	value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UserCreated {
	#[serde(deserialize_with = "text")]
	pub email: Option<String>,
	#[serde(deserialize_with = "text")]
	pub name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OtpRequested {
	#[serde(deserialize_with = "text")]
	pub email: Option<String>,
	/// Kept as the string it was published as, so leading zeros survive.
	#[serde(deserialize_with = "text")]
	pub otp: Option<String>,
	#[serde(rename = "type", deserialize_with = "text")]
	pub kind: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SigninDetected {
	#[serde(deserialize_with = "text")]
	pub email: Option<String>,
	#[serde(deserialize_with = "text")]
	pub full_name: Option<String>,
	/// The raw User-Agent header.
	#[serde(deserialize_with = "text")]
	pub browser: Option<String>,
	#[serde(deserialize_with = "text")]
	pub ip: Option<String>,
	#[serde(deserialize_with = "text")]
	pub location: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InviteCreated {
	#[serde(deserialize_with = "text")]
	pub email: Option<String>,
	#[serde(deserialize_with = "text")]
	pub organization_name: Option<String>,
	#[serde(deserialize_with = "text")]
	pub invite_link: Option<String>,
	#[serde(deserialize_with = "text")]
	pub inviter_name: Option<String>,
	#[serde(deserialize_with = "text")]
	pub inviter_email: Option<String>,
	#[serde(deserialize_with = "flag")]
	pub is_resend: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OrganizationJoined {
	#[serde(deserialize_with = "text")]
	pub organization_id: Option<String>,
	#[serde(deserialize_with = "text")]
	pub org_name: Option<String>,
	#[serde(deserialize_with = "text")]
	pub user_email: Option<String>,
	#[serde(deserialize_with = "text")]
	pub member_name: Option<String>,
	#[serde(deserialize_with = "text")]
	pub role: Option<String>,
	#[serde(deserialize_with = "text")]
	pub inviter_name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ApiKeyCreated {
	#[serde(deserialize_with = "text")]
	pub api_key_id: Option<String>,
	#[serde(rename = "organizationId", deserialize_with = "text")]
	pub organization_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DomainVerified {
	#[serde(deserialize_with = "text")]
	pub domain_id: Option<String>,
	#[serde(deserialize_with = "text")]
	pub organization_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DnsRecord {
	#[serde(rename = "type", deserialize_with = "text")]
	pub kind: Option<String>,
	#[serde(deserialize_with = "text")]
	pub name: Option<String>,
	#[serde(deserialize_with = "text")]
	pub value: Option<String>,
	#[serde(deserialize_with = "num")]
	pub priority: Option<f64>,
	#[serde(deserialize_with = "text")]
	pub ttl: Option<String>,
	#[serde(deserialize_with = "text")]
	pub record_type_name: Option<String>,
	#[serde(deserialize_with = "text")]
	pub purpose: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DnsConfigRequested {
	#[serde(deserialize_with = "text")]
	pub email: Option<String>,
	#[serde(deserialize_with = "text")]
	pub domain: Option<String>,
	/// Not sent by `domain` yet; when present it gets its own limit.
	#[serde(deserialize_with = "text")]
	pub organization_id: Option<String>,
	#[serde(deserialize_with = "list")]
	pub records: Vec<DnsRecord>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ContactExportReady {
	#[serde(deserialize_with = "text")]
	pub organization_id: Option<String>,
	#[serde(deserialize_with = "text")]
	pub to: Option<String>,
	#[serde(deserialize_with = "text")]
	pub export_id: Option<String>,
	#[serde(deserialize_with = "text")]
	pub download_url: Option<String>,
	#[serde(deserialize_with = "num")]
	pub total_rows: Option<f64>,
	#[serde(deserialize_with = "text")]
	pub file_name: Option<String>,
	#[serde(deserialize_with = "text")]
	pub expires_at: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StartupApplicationApproved {
	#[serde(deserialize_with = "text")]
	pub application_id: Option<String>,
	#[serde(deserialize_with = "text")]
	pub email: Option<String>,
	#[serde(deserialize_with = "text")]
	pub full_name: Option<String>,
	#[serde(deserialize_with = "text")]
	pub company: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Warmup {
	pub day: u32,
	pub total_days: u32,
	/// "shared" or "defer".
	pub overflow: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DedicatedIpOwnerNotified {
	#[serde(deserialize_with = "text")]
	pub assignment_id: Option<String>,
	#[serde(deserialize_with = "text")]
	pub organization_id: Option<String>,
	#[serde(deserialize_with = "text")]
	pub owner_email: Option<String>,
	#[serde(deserialize_with = "text")]
	pub owner_name: Option<String>,
	#[serde(deserialize_with = "text")]
	pub address: Option<String>,
	#[serde(deserialize_with = "text")]
	pub hostname: Option<String>,
	/// `null` (or anything that is not a warmup object) means no warmup.
	#[serde(deserialize_with = "lenient")]
	pub warmup: Option<Warmup>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReputationNotice {
	#[serde(deserialize_with = "text")]
	pub notice_id: Option<String>,
	#[serde(deserialize_with = "text")]
	pub organization_id: Option<String>,
	#[serde(deserialize_with = "text")]
	pub domain_id: Option<String>,
	#[serde(deserialize_with = "num")]
	pub level: Option<f64>,
	#[serde(deserialize_with = "text")]
	pub reason: Option<String>,
	#[serde(deserialize_with = "num")]
	pub sent: Option<f64>,
	#[serde(deserialize_with = "num")]
	pub bounced: Option<f64>,
	#[serde(deserialize_with = "num")]
	pub complaint: Option<f64>,
	#[serde(deserialize_with = "num")]
	pub bounce_rate: Option<f64>,
	#[serde(deserialize_with = "num")]
	pub complaint_rate: Option<f64>,
	#[serde(deserialize_with = "num")]
	pub bounce_block_rate: Option<f64>,
	#[serde(deserialize_with = "num")]
	pub complaint_block_rate: Option<f64>,
	#[serde(deserialize_with = "text")]
	pub paused_until: Option<String>,
}

/// `organization.restricted`, published by `admin`. Only the organization
/// id is used: the message and whether the organization is still restricted
/// are read from the database (NATS is unauthenticated).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OrganizationRestricted {
	#[serde(deserialize_with = "text")]
	pub organization_id: Option<String>,
}

/// `quota.warning`. Today `credits` sends only `email` (empty),
/// `percentage` and `resourceType`; the rest is what it must add before
/// this mail can say anything true (see `subscribers/billing.rs`).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct QuotaWarning {
	#[serde(deserialize_with = "text")]
	pub organization_id: Option<String>,
	#[serde(deserialize_with = "text")]
	pub email: Option<String>,
	#[serde(deserialize_with = "num")]
	pub percentage: Option<f64>,
	#[serde(deserialize_with = "text")]
	pub resource_type: Option<String>,
	#[serde(deserialize_with = "num")]
	pub credits_used: Option<f64>,
	#[serde(deserialize_with = "num")]
	pub monthly_credits: Option<f64>,
	/// ISO timestamp the quota resets at.
	#[serde(deserialize_with = "text")]
	pub period_end: Option<String>,
}

// ── Database rows ──

#[derive(Debug, sqlx::FromRow)]
pub struct ApiKeyRow {
	pub name: Option<String>,
	pub prefix: Option<String>,
	pub created_at: NaiveDateTime,
	pub organization_id: Option<String>,
	pub user_name: String,
	pub user_email: String,
}

#[derive(Debug, sqlx::FromRow)]
pub struct DomainRow {
	pub domain: String,
	pub is_sending_email_enabled: bool,
	pub is_receiving_email_enabled: bool,
	pub is_click_tracking_enabled: bool,
	pub is_open_tracking_enabled: bool,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Recipient {
	pub email: String,
	pub name: String,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn payloads_decode_leniently() {
		let otp: OtpRequested =
			serde_json::from_str(r#"{"email":"a@b.c","otp":"012345","type":"sign-in","extra":1}"#)
				.unwrap();
		assert_eq!(otp.otp.as_deref(), Some("012345"));
		assert_eq!(otp.kind.as_deref(), Some("sign-in"));

		let numeric: OtpRequested = serde_json::from_str(r#"{"otp":12345,"email":null}"#).unwrap();
		assert_eq!(numeric.otp.as_deref(), Some("12345"));
		assert_eq!(numeric.email, None);

		let export: ContactExportReady =
			serde_json::from_str(r#"{"totalRows":"1200","exportId":7}"#).unwrap();
		assert_eq!(export.total_rows, Some(1200.0));
		assert_eq!(export.export_id.as_deref(), Some("7"));

		// Old DNS payloads: no purpose / recordTypeName, plus junk entries.
		let dns: DnsConfigRequested = serde_json::from_str(
			r#"{"email":"a@b.c","domain":"x.com","records":[{"type":"TXT","name":"x.com","value":"v=spf1 -all"},"junk",{"type":"MX","priority":"10"}]}"#,
		)
		.unwrap();
		assert_eq!(dns.records.len(), 2);
		assert_eq!(dns.records[1].priority, Some(10.0));

		let not_a_list: DnsConfigRequested = serde_json::from_str(r#"{"records":{}}"#).unwrap();
		assert!(not_a_list.records.is_empty());

		let empty: ReputationNotice = serde_json::from_str("{}").unwrap();
		assert_eq!(empty.level, None);
		assert_eq!(present(&Some("  ".into())), None);
	}
}
