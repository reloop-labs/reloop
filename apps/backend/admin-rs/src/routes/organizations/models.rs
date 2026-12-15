//! Request and response types of the organizations routes
//! (`AdminModel.organizationsResponse`, `organizationDetail`,
//! `updateOrgStatusBody`, `convertPlanBody` / `convertPlanResponse`,
//! `downgradePlanBody` / `downgradePlanResponse`). Rows that serialize as
//! they are read derive both `FromRow` and `Serialize`.

use chrono::NaiveDateTime;
use reloop_service::pricing::{PlanId, PlanLimits};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use utoipa::{IntoParams, ToSchema};

use crate::models::EmailAttachment;

// ── List ───────────────────────────────────────────────────────────────────

/// `organization.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum OrganizationStatus {
	Active,
	Suspended,
	Deleted,
}

impl OrganizationStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Active => "active",
			Self::Suspended => "suspended",
			Self::Deleted => "deleted",
		}
	}
}

/// The `plan` filter of the list (Pay as you go is not offered).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PlanFilter {
	Free,
	Individual,
	Startup,
	Enterprise,
}

impl PlanFilter {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Free => "free",
			Self::Individual => "individual",
			Self::Startup => "startup",
			Self::Enterprise => "enterprise",
		}
	}
}

#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ListOrganizationsQuery {
	pub limit: Option<i64>,
	pub offset: Option<i64>,
	/// Matches the name or slug (case-insensitive substring).
	pub q: Option<String>,
	pub is_suspect: Option<bool>,
	#[param(value_type = Option<String>)]
	pub status: Option<OrganizationStatus>,
	/// `free` also matches organizations without a plan row.
	#[param(value_type = Option<String>)]
	pub plan: Option<PlanFilter>,
}

/// One row of the list query.
#[derive(Debug, Clone, FromRow)]
pub struct OrganizationListRow {
	pub id: String,
	pub name: String,
	pub slug: String,
	pub status: String,
	pub created_at: NaiveDateTime,
	pub billing_email: Option<String>,
	pub credits_remaining: Option<i32>,
	pub prepaid_credits: Option<i32>,
	pub prepaid_expires_at: Option<NaiveDateTime>,
	pub plan_id: Option<String>,
	pub is_suspect: bool,
	pub suspect_reason: Option<String>,
	pub suspect_severity: Option<String>,
	pub suspect_category: Option<String>,
	pub suspect_updated_at: Option<NaiveDateTime>,
}

/// `AdminModel.organizationItem`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationItem {
	pub id: String,
	pub name: String,
	pub slug: String,
	pub status: String,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	pub billing_email: Option<String>,
	pub member_count: i64,
	pub domain_count: i64,
	pub credits_remaining: Option<i32>,
	pub prepaid_credits: Option<i32>,
	pub plan_id: Option<String>,
	pub is_suspect: bool,
	pub suspect_reason: Option<String>,
	pub suspect_severity: Option<String>,
	pub suspect_category: Option<String>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub suspect_updated_at: Option<NaiveDateTime>,
}

/// `AdminModel.organizationsResponse`.
#[derive(Debug, Serialize, ToSchema)]
pub struct OrganizationsResponse {
	pub items: Vec<OrganizationItem>,
	pub total: i64,
}

// ── Detail ─────────────────────────────────────────────────────────────────

/// An `organization` row.
#[derive(Debug, Clone, FromRow)]
pub struct OrganizationRow {
	pub id: String,
	pub name: String,
	pub slug: String,
	pub status: String,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
	pub billing_email: Option<String>,
	pub billing_name: Option<String>,
	pub logo: Option<String>,
	pub external_customer_id: Option<String>,
	pub is_suspect: bool,
	pub suspect_reason: Option<String>,
	pub suspect_severity: Option<String>,
	pub suspect_category: Option<String>,
	pub suspect_updated_at: Option<NaiveDateTime>,
}

/// The active reputation pause on one of the organization's domains.
#[derive(Debug, Clone, FromRow)]
pub struct SendingBlockRow {
	pub domain: Option<String>,
	pub reason: String,
	/// `real` columns read as text, so `0.05` stays `0.05` and not the
	/// float4 widening `0.05000000074505806`.
	pub bounce_rate: String,
	pub complaint_rate: String,
	pub expires_at: NaiveDateTime,
	pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SendingBlock {
	/// Paused sending domain; null for a legacy org-wide pause.
	pub domain: Option<String>,
	pub reason: String,
	pub bounce_rate: f64,
	pub complaint_rate: f64,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub expires_at: NaiveDateTime,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

impl From<SendingBlockRow> for SendingBlock {
	fn from(row: SendingBlockRow) -> Self {
		Self {
			domain: row.domain,
			reason: row.reason,
			bounce_rate: row.bounce_rate.parse().unwrap_or(0.0),
			complaint_rate: row.complaint_rate.parse().unwrap_or(0.0),
			expires_at: row.expires_at,
			created_at: row.created_at,
		}
	}
}

#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationCounts {
	pub members: i64,
	pub domains: i64,
	pub api_keys: i64,
	pub templates: i64,
	pub webhooks: i64,
	pub mailboxes: i64,
	pub emails: i64,
	pub support_threads: i64,
}

/// The `apikey`, `template`, `webhook`, `mailbox` and `email_log` totals.
#[derive(Debug, Clone, Default, FromRow)]
pub struct ResourceCounts {
	pub api_keys: i64,
	pub templates: i64,
	pub webhooks: i64,
	pub mailboxes: i64,
	pub emails: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct StatusCounts {
	pub sent: i64,
	pub failed: i64,
	pub bounced: i64,
	pub delivered: i64,
}

#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct EmailStats {
	pub today: StatusCounts,
	pub week: StatusCounts,
}

#[derive(Debug, Clone, Default, FromRow)]
pub struct EmailStatsRow {
	pub sent_today: i64,
	pub failed_today: i64,
	pub bounced_today: i64,
	pub delivered_today: i64,
	pub sent_week: i64,
	pub failed_week: i64,
	pub bounced_week: i64,
	pub delivered_week: i64,
}

impl From<EmailStatsRow> for EmailStats {
	fn from(r: EmailStatsRow) -> Self {
		Self {
			today: StatusCounts {
				sent: r.sent_today,
				failed: r.failed_today,
				bounced: r.bounced_today,
				delivered: r.delivered_today,
			},
			week: StatusCounts {
				sent: r.sent_week,
				failed: r.failed_week,
				bounced: r.bounced_week,
				delivered: r.delivered_week,
			},
		}
	}
}

/// An `organization_credits` row (the fields the admin routes read).
#[derive(Debug, Clone, FromRow)]
pub struct CreditsRow {
	pub id: String,
	pub credits_used: i32,
	pub credits_remaining: i32,
	pub monthly_credits: i32,
	pub prepaid_credits: i32,
	pub prepaid_expires_at: Option<NaiveDateTime>,
	pub status: String,
	pub current_period_start: NaiveDateTime,
	pub current_period_end: NaiveDateTime,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationCredits {
	pub credits_used: i32,
	pub credits_remaining: i32,
	pub monthly_credits: i32,
	pub status: String,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub current_period_start: NaiveDateTime,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub current_period_end: NaiveDateTime,
	/// Unexpired pay-as-you-go balance, spent after the monthly pool.
	pub prepaid_credits: i32,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub prepaid_expires_at: Option<NaiveDateTime>,
}

/// An `organization_plan` row.
#[derive(Debug, Clone, FromRow)]
pub struct PlanRow {
	pub id: String,
	pub plan_id: String,
	pub monthly_emails: i32,
	pub daily_email_limit: Option<i32>,
	pub overage_enabled: bool,
	pub max_agent_inboxes: i32,
	pub max_webhooks: i32,
	pub max_custom_domains: i32,
	pub max_attachment_bytes: i32,
	pub data_retention_days: i32,
	pub dedicated_ip_count: i32,
	pub max_smtp_providers: i32,
}

impl PlanRow {
	/// The row's plan id; the column is the `plan_id` enum, so only a plan
	/// added to Postgres before the catalog could fail to parse.
	pub fn plan(&self) -> Option<PlanId> {
		PlanId::parse(&self.plan_id)
	}

	/// `limitsFromRow`.
	pub fn limits(&self) -> Option<PlanLimits> {
		Some(PlanLimits {
			plan_id: self.plan()?,
			monthly_emails: self.monthly_emails.into(),
			daily_email_limit: self.daily_email_limit.map(Into::into),
			overage_enabled: self.overage_enabled,
			max_agent_inboxes: self.max_agent_inboxes.into(),
			max_webhooks: self.max_webhooks.into(),
			max_custom_domains: self.max_custom_domains.into(),
			max_attachment_bytes: self.max_attachment_bytes.into(),
			data_retention_days: self.data_retention_days.into(),
			dedicated_ip_count: self.dedicated_ip_count.into(),
			max_smtp_providers: self.max_smtp_providers.into(),
		})
	}
}

/// `AdminModel.planInfo` (no `maxSmtpProviders`).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanInfo {
	pub plan_id: String,
	pub monthly_emails: i32,
	pub daily_email_limit: Option<i32>,
	pub overage_enabled: bool,
	pub max_agent_inboxes: i32,
	pub max_webhooks: i32,
	pub max_custom_domains: i32,
	pub max_attachment_bytes: i32,
	pub data_retention_days: i32,
	pub dedicated_ip_count: i32,
}

impl From<PlanRow> for PlanInfo {
	fn from(p: PlanRow) -> Self {
		Self {
			plan_id: p.plan_id,
			monthly_emails: p.monthly_emails,
			daily_email_limit: p.daily_email_limit,
			overage_enabled: p.overage_enabled,
			max_agent_inboxes: p.max_agent_inboxes,
			max_webhooks: p.max_webhooks,
			max_custom_domains: p.max_custom_domains,
			max_attachment_bytes: p.max_attachment_bytes,
			data_retention_days: p.data_retention_days,
			dedicated_ip_count: p.dedicated_ip_count,
		}
	}
}

#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationMember {
	pub id: String,
	pub role: String,
	pub user_id: String,
	pub user_name: String,
	pub user_email: String,
	pub user_image: Option<String>,
	pub user_banned: bool,
	pub user_role: String,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

/// A live `domain` row, before the daily-cap fields are worked out.
#[derive(Debug, Clone, FromRow)]
pub struct DomainRow {
	pub id: String,
	pub domain: String,
	pub status: String,
	pub system_verified: bool,
	pub created_at: NaiveDateTime,
	pub registered_at: Option<NaiveDateTime>,
	pub daily_cap_override: Option<i32>,
	pub sending_blocked_at: Option<NaiveDateTime>,
	pub sending_blocked_message: Option<String>,
	pub sending_blocked_source: Option<String>,
}

/// A domain with its warmup / daily cap.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationDomain {
	pub id: String,
	pub domain: String,
	pub status: String,
	pub system_verified: bool,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	pub daily_cap_override: Option<i32>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub sending_blocked_at: Option<NaiveDateTime>,
	pub sending_blocked_message: Option<String>,
	pub sending_blocked_source: Option<String>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub registrar_created_at: Option<NaiveDateTime>,
	pub age_days: i64,
	pub age_cap: Option<i64>,
	pub daily_cap: Option<i64>,
	pub sent_today: i64,
	pub remaining: Option<i64>,
	/// `override`, `stored` or `reloop`.
	pub source: String,
}

#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationApiKey {
	pub id: String,
	pub name: Option<String>,
	pub prefix: Option<String>,
	pub start: Option<String>,
	pub enabled: bool,
	pub user_id: String,
	pub user_email: String,
	pub request_count: i32,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub last_request: Option<NaiveDateTime>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub expires_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationTemplate {
	pub id: String,
	pub name: String,
	pub status: String,
	pub subject: Option<String>,
	pub from_email: Option<String>,
	pub current_version: i32,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub updated_at: NaiveDateTime,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationWebhook {
	pub id: String,
	pub name: String,
	pub url: String,
	pub status: String,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub updated_at: NaiveDateTime,
}

#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationMailbox {
	pub id: String,
	pub email: String,
	pub display_name: Option<String>,
	pub status: String,
	pub domain: Option<String>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

/// An `email_log` row; `attachments` is the raw JSON column.
#[derive(Debug, Clone, FromRow)]
pub struct RecentEmailRow {
	pub id: String,
	pub from_email: String,
	pub to_emails: Value,
	pub subject: String,
	pub status: String,
	pub attachments: Option<Value>,
	pub created_at: NaiveDateTime,
	pub sent_at: Option<NaiveDateTime>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecentEmail {
	pub id: String,
	pub from_email: String,
	pub to_emails: Value,
	pub subject: String,
	pub status: String,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub sent_at: Option<NaiveDateTime>,
	pub attachments: Vec<EmailAttachment>,
}

/// The stored attachment list as the response shows it:
/// `contentDisposition` and `contentId` are always present (`null` when
/// unset). An entry missing a required field is left out, where TS failed
/// the whole response.
pub fn attachments_from_json(value: Option<Value>) -> Vec<EmailAttachment> {
	let Some(Value::Array(items)) = value else {
		return Vec::new();
	};
	items
		.into_iter()
		.filter_map(|item| serde_json::from_value::<EmailAttachment>(item).ok())
		.map(|mut att| {
			att.content_disposition = Some(att.content_disposition.flatten());
			att.content_id = Some(att.content_id.flatten());
			att
		})
		.collect()
}

impl From<RecentEmailRow> for RecentEmail {
	fn from(row: RecentEmailRow) -> Self {
		Self {
			id: row.id,
			from_email: row.from_email,
			to_emails: row.to_emails,
			subject: row.subject,
			status: row.status,
			created_at: row.created_at,
			sent_at: row.sent_at,
			attachments: attachments_from_json(row.attachments),
		}
	}
}

#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationSupportConversation {
	pub id: String,
	pub user_id: String,
	pub status: String,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub last_message_at: NaiveDateTime,
	pub last_message_preview: Option<String>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	pub user_name: Option<String>,
	pub user_email: Option<String>,
}

#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationAuditItem {
	pub id: String,
	pub actor_user_id: String,
	pub actor_email: Option<String>,
	pub actor_name: Option<String>,
	pub action: String,
	pub resource_type: String,
	pub resource_id: Option<String>,
	pub metadata: Option<Value>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

/// `AdminModel.organizationDetail`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationDetail {
	pub id: String,
	pub name: String,
	pub slug: String,
	pub status: String,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub updated_at: NaiveDateTime,
	pub billing_email: Option<String>,
	pub billing_name: Option<String>,
	pub logo: Option<String>,
	pub external_customer_id: Option<String>,
	pub is_suspect: bool,
	pub suspect_reason: Option<String>,
	pub suspect_severity: Option<String>,
	pub suspect_category: Option<String>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub suspect_updated_at: Option<NaiveDateTime>,
	pub sending_block: Option<SendingBlock>,
	pub counts: OrganizationCounts,
	pub email_stats: EmailStats,
	pub credits: Option<OrganizationCredits>,
	pub plan: Option<PlanInfo>,
	pub members: Vec<OrganizationMember>,
	pub domains: Vec<OrganizationDomain>,
	pub api_keys: Vec<OrganizationApiKey>,
	pub templates: Vec<OrganizationTemplate>,
	pub webhooks: Vec<OrganizationWebhook>,
	pub mailboxes: Vec<OrganizationMailbox>,
	pub recent_emails: Vec<RecentEmail>,
	pub support_conversations: Vec<OrganizationSupportConversation>,
	pub recent_audit: Vec<OrganizationAuditItem>,
}

// ── Status ─────────────────────────────────────────────────────────────────

/// `AdminModel.updateOrgStatusBody`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateOrgStatusBody {
	pub status: OrganizationStatus,
	#[serde(default)]
	pub reason: Option<String>,
}

// ── Convert / downgrade ────────────────────────────────────────────────────

/// The plans an admin can convert to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ConvertTarget {
	#[default]
	Individual,
	Startup,
	Enterprise,
}

impl ConvertTarget {
	pub fn plan(self) -> PlanId {
		match self {
			Self::Individual => PlanId::Individual,
			Self::Startup => PlanId::Startup,
			Self::Enterprise => PlanId::Enterprise,
		}
	}
}

/// `comped` (free grant) or `paid` (paid outside Polar).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ConvertMode {
	#[default]
	Comped,
	Paid,
}

impl ConvertMode {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Comped => "comped",
			Self::Paid => "paid",
		}
	}
}

/// `AdminModel.convertPlanBody`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConvertPlanBody {
	/// Default `individual` (Pro).
	#[serde(default)]
	pub target_plan_id: Option<ConvertTarget>,
	/// Default `comped`.
	#[serde(default)]
	pub mode: Option<ConvertMode>,
	#[serde(default)]
	pub reason: Option<String>,
}

/// `AdminModel.convertPlanResponse` (the TS schema leaves out
/// `maxSmtpProviders`, so Elysia stripped it).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConvertPlanResponse {
	pub organization_id: String,
	pub previous_plan_id: PlanId,
	pub plan_id: PlanId,
	pub monthly_emails: i64,
	pub daily_email_limit: Option<i64>,
	pub overage_enabled: bool,
	pub max_agent_inboxes: i64,
	pub max_webhooks: i64,
	pub max_custom_domains: i64,
	pub max_attachment_bytes: i64,
	pub data_retention_days: i64,
	pub dedicated_ip_count: i64,
	pub mode: ConvertMode,
}

/// `AdminModel.downgradePlanBody`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct DowngradePlanBody {
	#[serde(default)]
	pub reason: Option<String>,
}

/// `AdminModel.downgradePlanResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DowngradePlanResponse {
	pub organization_id: String,
	pub previous_plan_id: String,
	pub plan_id: PlanId,
}

/// An `organization_subscription` row.
#[derive(Debug, Clone, FromRow)]
pub struct SubscriptionRow {
	pub id: String,
	pub status: String,
	pub polar_subscription_id: Option<String>,
}
