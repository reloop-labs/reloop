//! Request and response bodies of the billing routes (`/v1/billing/*`) and
//! the Polar webhook, from `CreditsModel`.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// `POST /v1/billing/checkout` body: `planId` is `individual` or `startup`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutBody {
	pub plan_id: String,
}

/// `POST /v1/billing/credits/checkout` body: `emails` is an integer ≥ 1.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreditsCheckoutBody {
	#[schema(value_type = i64)]
	pub emails: serde_json::Number,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutResponse {
	pub url: String,
	pub checkout_id: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PortalResponse {
	pub url: String,
}

/// `{ "received": true }`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct WebhookAccepted {
	pub received: bool,
}

/// `PATCH /v1/billing/admin/organizations/{organizationId}/plan` body. Every
/// field is optional; `dailyEmailLimit: null` removes the daily cap, which
/// is different from leaving it out (keep the current value). Limits are
/// JSON numbers (a whole float such as `5000.0` is accepted, as `t.Number()`
/// did); the handler checks they are integers in range.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdminPlanPatchBody {
	#[schema(value_type = Option<i64>)]
	pub monthly_emails: Option<serde_json::Number>,
	#[serde(default, deserialize_with = "explicit_null")]
	#[schema(value_type = Option<i64>)]
	pub daily_email_limit: Option<Option<serde_json::Number>>,
	pub overage_enabled: Option<bool>,
	#[schema(value_type = Option<i64>)]
	pub max_agent_inboxes: Option<serde_json::Number>,
	#[schema(value_type = Option<i64>)]
	pub max_webhooks: Option<serde_json::Number>,
	#[schema(value_type = Option<i64>)]
	pub max_custom_domains: Option<serde_json::Number>,
	#[schema(value_type = Option<i64>)]
	pub max_attachment_bytes: Option<serde_json::Number>,
	#[schema(value_type = Option<i64>)]
	pub data_retention_days: Option<serde_json::Number>,
	#[schema(value_type = Option<i64>)]
	pub dedicated_ip_count: Option<serde_json::Number>,
	#[schema(value_type = Option<i64>)]
	pub max_smtp_providers: Option<serde_json::Number>,
}

/// A present `null` is `Some(None)`, a missing field `None`.
fn explicit_null<'de, D: serde::Deserializer<'de>>(
	d: D,
) -> Result<Option<Option<serde_json::Number>>, D::Error> {
	Option::<serde_json::Number>::deserialize(d).map(Some)
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdminPlanPatchResponse {
	pub organization_id: String,
	pub plan_id: String,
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

/// One `GET /v1/billing/periods` item (dates as ISO strings).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BillingPeriodItem {
	pub id: String,
	pub plan_id: String,
	pub period_start: String,
	pub period_end: String,
	pub included_emails: i64,
	pub emails_used: i64,
	pub emails_overage: i64,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn patch_tells_null_from_missing() {
		let p: AdminPlanPatchBody = serde_json::from_str(r#"{"dailyEmailLimit":null}"#).unwrap();
		assert_eq!(p.daily_email_limit, Some(None));
		let p: AdminPlanPatchBody = serde_json::from_str(r#"{"maxWebhooks":9}"#).unwrap();
		assert_eq!(p.daily_email_limit, None);
		assert_eq!(p.max_webhooks.map(|n| n.to_string()).as_deref(), Some("9"));
	}
}
