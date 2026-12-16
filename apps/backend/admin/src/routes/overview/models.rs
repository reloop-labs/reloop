//! Response types of the overview routes (`AdminModel.overviewResponse`,
//! `overviewAnalyticsResponse`).

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::models::ts;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AttentionSeverity {
	Critical,
	Warning,
	Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct AttentionItem {
	pub id: &'static str,
	pub severity: AttentionSeverity,
	pub title: &'static str,
	pub description: &'static str,
	pub href: &'static str,
	pub count: i64,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct RecentAuditItem {
	pub id: String,
	pub actor_user_id: String,
	pub actor_email: Option<String>,
	pub actor_name: Option<String>,
	pub action: String,
	pub resource_type: String,
	pub resource_id: Option<String>,
	pub organization_id: Option<String>,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct OrganizationCounts {
	pub total: i64,
	pub active: i64,
	pub suspended: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DomainCounts {
	pub total: i64,
	pub active: i64,
	pub failed: i64,
	pub suspended: i64,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailCounts {
	pub sent_today: i64,
	pub bounced_today: i64,
	pub failed_today: i64,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreditCounts {
	pub total_remaining: i64,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SupportCounts {
	pub open_conversations: i64,
	pub unread_messages: i64,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OverviewResponse {
	pub users: i64,
	pub organizations: OrganizationCounts,
	pub domains: DomainCounts,
	pub emails: EmailCounts,
	pub credits: CreditCounts,
	pub support: SupportCounts,
	pub attention: Vec<AttentionItem>,
	pub recent_audit: Vec<RecentAuditItem>,
}

/// `7d`, `30d` or `90d`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum AnalyticsRange {
	#[serde(rename = "7d")]
	Days7,
	#[default]
	#[serde(rename = "30d")]
	Days30,
	#[serde(rename = "90d")]
	Days90,
}

impl AnalyticsRange {
	pub fn days(self) -> i64 {
		match self {
			Self::Days7 => 7,
			Self::Days30 => 30,
			Self::Days90 => 90,
		}
	}
}

#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AnalyticsQuery {
	/// `7d`, `30d` (default) or `90d`.
	#[param(value_type = Option<String>)]
	pub range: Option<AnalyticsRange>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, ToSchema, sqlx::FromRow)]
pub struct AnalyticsTotals {
	pub emails: i64,
	pub delivered: i64,
	pub bounced: i64,
	pub failed: i64,
	pub users: i64,
	pub organizations: i64,
	pub domains: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TotalsPair {
	pub current: AnalyticsTotals,
	pub previous: AnalyticsTotals,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct DailyBucket {
	pub date: String,
	pub delivered: i64,
	pub bounced: i64,
	pub failed: i64,
	pub other: i64,
	pub users: i64,
	pub organizations: i64,
	pub domains: i64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct DomainStatusCounts {
	pub pending: i64,
	pub verifying: i64,
	pub active: i64,
	pub suspended: i64,
	pub failed: i64,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct RecentDomain {
	pub id: String,
	pub domain: String,
	pub status: String,
	pub organization_id: String,
	pub organization_name: Option<String>,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct TopOrganization {
	pub organization_id: String,
	pub organization_name: Option<String>,
	pub total: i64,
	pub delivered: i64,
	pub bounced: i64,
	pub failed: i64,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OverviewAnalyticsResponse {
	pub range: AnalyticsRange,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub from: NaiveDateTime,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub to: NaiveDateTime,
	pub totals: TotalsPair,
	pub daily: Vec<DailyBucket>,
	pub domain_status: DomainStatusCounts,
	pub recent_domains: Vec<RecentDomain>,
	pub top_organizations: Vec<TopOrganization>,
}

/// A count for the selected range and the equal range before it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CountPair {
	pub current: i64,
	pub previous: i64,
}

/// A ratio (0..=1) for the selected range and the equal range before it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct RatePair {
	pub current: f64,
	pub previous: f64,
}

/// Live send-pipeline health; point-in-time counts, no comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SendHealth {
	/// `failed` emails created in the last hour whose error starts with
	/// `Failed to transmit email` (the MTA refused or was unreachable).
	pub failed_injects_last_hour: i64,
	/// The same since UTC midnight.
	pub failed_injects_today: i64,
	/// `pending` emails whose injection outcome is unknown (`outcome_unknown:`).
	pub outcome_unknown_pending: i64,
	/// `pending` emails older than 15 minutes with no delivery event at all.
	pub stuck_pending: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliverabilityMetrics {
	/// Emails accepted for sending (every `email_log` row created in the range).
	pub sent: CountPair,
	pub delivered: CountPair,
	pub bounced: CountPair,
	/// Spam complaints (`email_log.status = 'spam'`).
	pub complained: CountPair,
	/// Emails with at least one `deferred` event.
	pub deferred: CountPair,
	pub failed: CountPair,
	/// The rates are over `sent`, 0 when nothing was sent.
	pub delivery_rate: RatePair,
	pub bounce_rate: RatePair,
	pub complaint_rate: RatePair,
	pub deferral_rate: RatePair,
	pub failure_rate: RatePair,
	pub health: SendHealth,
}

/// An organization over the bounce or complaint threshold in the range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct FlaggedOrganization {
	pub organization_id: String,
	pub name: String,
	pub sent: i64,
	pub bounce_rate: f64,
	pub complaint_rate: f64,
}

/// Suspects not yet acted on: users not banned, organizations not suspended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SuspectCounts {
	pub users: i64,
	pub organizations: i64,
	pub total: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AbuseMetrics {
	/// Organizations with at least 100 sends in the range and a bounce rate
	/// above 5% or a complaint rate above 0.1%.
	pub flagged_orgs: CountPair,
	/// The worst ten of `flaggedOrgs.current`, by how far over a threshold.
	pub flagged_orgs_top: Vec<FlaggedOrganization>,
	/// Active organizations at spam-risk level `high` or `critical` now,
	/// among the candidates the spam-risk list scores.
	pub high_risk_orgs: i64,
	/// Organizations the spam-risk scan scored (at most 1,000).
	pub high_risk_scanned: i64,
	pub open_suspects: SuspectCounts,
	/// Organizations with an active reputation pause (`org_sending_block`).
	pub auto_paused_senders: i64,
	/// Live domains that cannot send: admin or Spamhaus block, `suspended`
	/// status, or an active reputation pause on the domain.
	pub blocked_domains: i64,
	pub suspended_orgs: i64,
	/// Reputation pauses that started in the range.
	pub sending_pauses: CountPair,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActivationRates {
	/// Share of the organizations created in the range that have verified a
	/// domain (now).
	pub domain_verified: RatePair,
	/// Share of the organizations created in the range that sent an email
	/// within 24 hours of being created.
	pub first_send_within_24h: RatePair,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GrowthMetrics {
	pub signups: CountPair,
	pub new_orgs: CountPair,
	pub activation: ActivationRates,
	/// Organizations with at least one send in the last 7 days, and in the
	/// 7 days before (independent of `range`).
	pub active_senders: CountPair,
}

/// Organizations per effective plan (`organization_plan`; none is `free`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PlanMix {
	pub free: i64,
	pub payg: i64,
	pub individual: i64,
	pub startup: i64,
	pub enterprise: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BillingMetrics {
	/// Organizations on a paid plan (`individual`, `startup`, `enterprise`)
	/// whose subscription is `active`.
	pub paying_orgs: i64,
	pub plan_mix: PlanMix,
	/// Credits charged for sent and received email in the range.
	pub credits_used: CountPair,
	/// Prepaid credit packs bought in the range, in credits.
	pub prepaid_credits_purchased: CountPair,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OverviewMetricsResponse {
	pub range: AnalyticsRange,
	/// Start of the range (`to` minus the range's days), ISO 8601 UTC.
	pub from: String,
	/// End of the range: when the metrics were computed.
	pub to: String,
	/// Start of the comparison range; it ends at `from`.
	pub previous_from: String,
	pub deliverability: DeliverabilityMetrics,
	pub abuse: AbuseMetrics,
	pub growth: GrowthMetrics,
	pub billing: BillingMetrics,
}
