//! One context per template, mirroring the props of `apps/backend/email/emails/*.tsx`
//! (same camelCase names, so the golden fixtures deserialize as-is).
//!
//! Differences from the TSX: props the templates defaulted to preview samples
//! are required here (or empty, for DNS record lists), and `None` means what a
//! falsy value meant in the template (e.g. `fullName: null` greets "there").

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyCreatedContext {
	pub full_name: Option<String>,
	pub key_name: String,
	pub key_prefix: String,
	/// Already formatted for display.
	pub created_at: String,
	pub ip_address: String,
	pub location: String,
	pub manage_keys_url: String,
	pub base_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WarmupOverflow {
	Shared,
	Defer,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Warmup {
	pub day: i64,
	pub total_days: i64,
	pub overflow: WarmupOverflow,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DedicatedIpAssignedContext {
	pub full_name: Option<String>,
	pub organization_name: String,
	pub address: String,
	pub hostname: String,
	/// `None` when the IP was assigned without a warmup.
	pub warmup: Option<Warmup>,
	pub dashboard_url: String,
	pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnsRecord {
	pub record_type: String,
	/// Display kind (`DKIM`, `SPF`, ...); empty falls back to `record_type`.
	#[serde(default)]
	pub record_type_name: String,
	pub name: String,
	pub value: String,
	pub ttl: String,
	pub priority: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnsConfigContext {
	pub full_name: Option<String>,
	pub domain: String,
	/// Domain verification (DKIM TXT).
	#[serde(default)]
	pub dkim_records: Vec<DnsRecord>,
	/// Enable sending (SPF TXT). `None` falls back to `spf_records`.
	#[serde(default)]
	pub sending_records: Option<Vec<DnsRecord>>,
	#[serde(default)]
	pub dmarc_records: Vec<DnsRecord>,
	/// Enable receiving (MX → inbound.*).
	#[serde(default)]
	pub receiving_records: Vec<DnsRecord>,
	/// Click/open tracking (CNAME).
	#[serde(default)]
	pub tracking_records: Vec<DnsRecord>,
	/// Legacy name for `sending_records`.
	#[serde(default)]
	pub spf_records: Option<Vec<DnsRecord>>,
	pub dashboard_url: String,
	pub base_url: String,
}

fn yes() -> bool {
	true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainVerifiedContext {
	pub full_name: Option<String>,
	pub domain: String,
	pub dashboard_url: String,
	pub base_url: String,
	#[serde(default = "yes")]
	pub is_sending_email_enabled: bool,
	#[serde(default)]
	pub is_receiving_email_enabled: bool,
	#[serde(default)]
	pub is_tracking_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReadyContext {
	pub total_rows: i64,
	pub file_name: String,
	pub download_url: String,
	/// ISO 8601 timestamp; empty or `None` reads "in 7 days".
	#[serde(default)]
	pub expires_at: Option<String>,
	pub dashboard_url: String,
	pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteContext {
	/// Greets the invitee by name when set.
	#[serde(default)]
	pub invitee_name: Option<String>,
	pub inviter_name: String,
	pub inviter_email: String,
	pub team_name: String,
	pub invite_url: String,
	pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgJoinedContext {
	pub member_name: Option<String>,
	pub org_name: String,
	pub role: String,
	pub inviter_name: String,
	pub dashboard_url: String,
	pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtpContext {
	pub otp: String,
	pub email: String,
	pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentFailedContext {
	pub full_name: Option<String>,
	pub plan_name: String,
	pub amount: String,
	pub failure_reason: String,
	pub next_retry_date: String,
	pub update_billing_url: String,
	pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWarningContext {
	pub full_name: Option<String>,
	pub percent_used: f64,
	pub emails_sent: i64,
	pub emails_limit: i64,
	pub reset_date: String,
	pub upgrade_url: String,
	pub dashboard_url: String,
	pub base_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeReason {
	BounceRate,
	ComplaintRate,
	DuplicateBurst,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationRestrictedContext {
	#[serde(default)]
	pub full_name: Option<String>,
	pub organization_name: String,
	/// What the customer is told (`organization.restriction_message`).
	pub message: String,
	/// `{BASE_URL}/dashboard/restricted`.
	pub support_url: String,
	pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReputationNoticeContext {
	pub full_name: Option<String>,
	pub organization_name: String,
	/// The sending domain the notice is about; pauses are per domain.
	pub domain: String,
	/// 1–3 = escalating warnings, 4 = sending paused.
	pub level: u8,
	pub reason: NoticeReason,
	pub sent: i64,
	pub bounced: i64,
	pub complaint: i64,
	pub bounce_rate: f64,
	pub complaint_rate: f64,
	pub bounce_block_rate: f64,
	pub complaint_block_rate: f64,
	/// Level 4 only, already formatted for display.
	#[serde(default)]
	pub paused_until: Option<String>,
	pub dashboard_url: String,
	pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SigninDetectedContext {
	pub full_name: Option<String>,
	pub email: String,
	pub location: String,
	/// Already formatted for display.
	pub time: String,
	pub browser: String,
	pub device: String,
	pub ip_address: String,
	pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupApprovedContext {
	#[serde(default)]
	pub full_name: Option<String>,
	/// `None` reads "your startup".
	#[serde(default)]
	pub company: Option<String>,
	#[serde(default)]
	pub email: Option<String>,
	pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrialEndingContext {
	pub full_name: Option<String>,
	pub days_left: i64,
	pub trial_end_date: String,
	pub current_plan: String,
	pub upgrade_url: String,
	pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WelcomeContext {
	pub full_name: Option<String>,
	pub base_url: String,
}
