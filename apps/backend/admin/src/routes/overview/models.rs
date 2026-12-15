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
