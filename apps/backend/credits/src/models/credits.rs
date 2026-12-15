//! Request and response bodies of the credits routes (`/v1/usage`,
//! `/v1/plan`, `/v1/org-plans`, `/v1/transactions`, `/v1/topup`), from
//! `CreditsModel`, and the rows behind them.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

/// `plan.entitlements`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Entitlements {
	pub monthly_emails: i64,
	pub daily_email_limit: Option<i64>,
	pub overage_enabled: bool,
	pub max_agent_inboxes: i64,
	pub max_webhooks: i64,
	pub max_custom_domains: i64,
	pub max_attachment_bytes: i64,
	pub data_retention_days: i64,
	pub dedicated_ip_count: i64,
	pub max_smtp_providers: i64,
}

/// `plan` in `/v1/usage` and `/v1/plan`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsagePlan {
	pub id: String,
	pub name: String,
	pub monthly_credits: i64,
	/// `"10.00"` or `"custom"`.
	pub base_price_usd: String,
	pub billing_cycle: String,
	pub rate_per_second: i64,
	pub rate_per_minute: i64,
	pub rate_per_hour: i64,
	pub max_attachment_size_mb: i64,
	pub overage_limit: i64,
	pub entitlements: Entitlements,
}

/// `subscription` in `/v1/usage`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsageSubscription {
	pub status: String,
	pub plan_id: String,
	pub cancel_at_period_end: bool,
	pub credits_used: i64,
	pub credits_remaining: i64,
	pub credits_sent: i64,
	pub credits_received: i64,
	pub current_period_start: String,
	pub current_period_end: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Prepaid {
	pub balance: i64,
	pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GrantedPlan {
	pub plan_id: String,
	pub name: String,
	pub granted_at: String,
}

/// `{used, limit}`; `limit: null` is unlimited.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResourceUsage {
	pub used: i64,
	pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Resources {
	pub agent_inboxes: ResourceUsage,
	pub webhooks: ResourceUsage,
	pub custom_domains: ResourceUsage,
	pub smtp_providers: ResourceUsage,
	pub contacts: ResourceUsage,
	pub team_members: ResourceUsage,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DailyUsage {
	pub sent: i64,
	pub limit: Option<i64>,
}

/// `GET /v1/usage` (`CreditsModel.usageResponse`).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsageResponse {
	pub self_hosted: bool,
	pub plan: UsagePlan,
	pub subscription: UsageSubscription,
	pub prepaid: Prepaid,
	pub granted_plan: Option<GrantedPlan>,
	pub resources: Resources,
	pub daily: DailyUsage,
}

/// `subscription` in `/v1/plan`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanSubscription {
	pub status: String,
	pub plan_id: String,
	pub cancel_at_period_end: bool,
	pub current_period_start: String,
	pub current_period_end: String,
	pub credits_used: i64,
	pub credits_remaining: i64,
}

/// `GET /v1/plan` (`CreditsModel.planResponse`).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanResponse {
	pub plan: UsagePlan,
	pub subscription: PlanSubscription,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrgPlan {
	pub organization_id: String,
	pub plan_id: String,
}

/// `GET /v1/org-plans`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrgPlansResponse {
	pub plans: Vec<OrgPlan>,
}

/// One `GET /v1/transactions` item (`CreditsModel.transactionItem`; Elysia
/// dropped `referenceId`, which the schema does not list).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TransactionItem {
	pub id: String,
	pub organization_id: String,
	pub organization_credits_id: String,
	pub entry_type: String,
	pub delta: i64,
	pub balance_after: i64,
	pub reason: Option<String>,
	pub created_at: String,
}

/// `POST /v1/topup` body. `amount` stays a JSON number until validated
/// (the TS accepted any number; an integer > 0 is required).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TopupBody {
	pub organization_id: String,
	#[schema(value_type = f64)]
	pub amount: serde_json::Number,
	#[serde(default)]
	pub reason: Option<String>,
	/// Validated as an object, as the TS body schema did; not stored.
	#[serde(default)]
	#[schema(value_type = Option<Object>)]
	#[allow(dead_code)]
	pub metadata: Option<serde_json::Map<String, Value>>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TopupResponse {
	pub success: bool,
}

/// Resource counts behind `GET /v1/usage`, read in one query.
#[derive(Debug, Clone, Default, PartialEq, Eq, sqlx::FromRow)]
pub struct UsageCounts {
	/// Credits charged for sends this period (one per recipient).
	pub credits_sent: i64,
	/// Non-spam received mail this period.
	pub credits_received: i64,
	pub agent_inboxes: i64,
	pub webhooks: i64,
	pub custom_domains: i64,
	/// Credits charged for sends since midnight UTC.
	pub daily_sent: i64,
	pub smtp_providers: i64,
	pub contacts: i64,
	pub team_members: i64,
}

/// The latest `organization.convert_to_*` admin action.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PlanConversion {
	/// `metadata.toPlan`, when it is a string.
	pub to_plan: Option<String>,
	pub created_at: chrono::NaiveDateTime,
}

/// A `credit_ledger` row as `/v1/transactions` reads it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LedgerRow {
	pub id: String,
	pub organization_id: String,
	pub organization_credits_id: String,
	pub entry_type: String,
	pub delta: i32,
	pub balance_after: i32,
	pub reason: Option<String>,
	pub created_at: chrono::NaiveDateTime,
}

impl From<LedgerRow> for TransactionItem {
	fn from(row: LedgerRow) -> Self {
		Self {
			id: row.id,
			organization_id: row.organization_id,
			organization_credits_id: row.organization_credits_id,
			entry_type: row.entry_type,
			delta: row.delta.into(),
			balance_after: row.balance_after.into(),
			reason: row.reason,
			created_at: reloop_service::billing::iso(row.created_at),
		}
	}
}
