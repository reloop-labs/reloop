//! `GET /v1/plan`.

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth, billing::iso, org_plan::OrgBillingRow};

use super::plan_view::usage_plan;
use crate::models::credits::{PlanResponse, PlanSubscription};
use crate::{errors, org_billing::get_or_provision_org_billing_tx, state::AppState};

/// Get plan & subscription info
///
/// Returns the active plan and subscription details for the authenticated user's organization
#[utoipa::path(
	get,
	path = "/v1/plan",
	tag = "Credits",
	operation_id = "getApiCreditsV1Plan",
	responses(
		(status = 200, body = PlanResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []), ("cookieAuth" = []))
)]
pub async fn get_plan(
	State(state): State<AppState>,
	Auth(ctx): Auth,
) -> ApiResult<Json<PlanResponse>> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let billing = get_or_provision_org_billing_tx(&state.db, organization_id)
		.await
		.map_err(|e| errors::database_error(format!("{e:#}")))?;
	Ok(Json(plan_response(&billing)))
}

/// The response, from the billing rows. Unlike `/v1/usage`, the period is
/// the subscription's and the attachment size is the plan's as stored.
pub fn plan_response(billing: &OrgBillingRow) -> PlanResponse {
	let subscription = &billing.subscription;
	PlanResponse {
		plan: usage_plan(billing, billing.plan.max_attachment_bytes.into()),
		subscription: PlanSubscription {
			status: subscription.status.clone(),
			plan_id: subscription.plan_id.as_str().to_string(),
			cancel_at_period_end: subscription.cancel_at_period_end,
			current_period_start: iso(subscription.current_period_start),
			current_period_end: iso(subscription.current_period_end),
			credits_used: billing.credits.credits_used.into(),
			credits_remaining: billing.credits.credits_remaining.into(),
		},
	}
}
