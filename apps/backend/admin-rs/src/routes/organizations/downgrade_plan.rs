//! `POST /v1/organizations/{organizationId}/downgrade-plan`
//! (`downgrade-plan.controllers.ts` and `@reloop/db`'s `downgradeOrgToFree`).

use axum::{
	Json,
	extract::{Path, State},
};
use chrono::NaiveDateTime;
use reloop_service::{
	ApiError, ApiResult,
	auth::AuthAdmin,
	billing::{add_months_utc, has_active_prepaid},
	pricing::{PlanId, apply_plan_change},
};
use serde_json::json;
use sqlx::{PgConnection, PgPool};

use super::{
	db::{self, ClosedPeriod, LedgerEntry},
	errors as org_errors,
	models::{CreditsRow, DowngradePlanBody, DowngradePlanResponse, PlanRow, SubscriptionRow},
};
use crate::{
	audit::{AdminAuditEntry, now_millis},
	errors,
	extract::JsonBody,
};

/// Polar is still billing the org; an admin downgrade would leave it charged.
const LIVE_POLAR_STATUSES: [&str; 3] = ["active", "past_due", "trialing"];

/// Downgrade organization to Free
///
/// Admin action to move a Pro (or higher) organization back to Free, or Pay as you go while it holds unexpired prepaid credits. Closes the current billing period, resets monthly credits and pauses inboxes over the Free cap. Refuses while a Polar subscription is still billing; cancel it in Polar instead.
#[utoipa::path(
	post,
	path = "/v1/organizations/{organizationId}/downgrade-plan",
	tag = "Admin",
	operation_id = "postApiAdminV1OrganizationsByOrganizationIdDowngrade-plan",
	params(("organizationId" = String, Path)),
	request_body = DowngradePlanBody,
	responses(
		(status = 200, body = DowngradePlanResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn downgrade_plan(
	AuthAdmin(ctx): AuthAdmin,
	State(pool): State<PgPool>,
	Path(organization_id): Path<String>,
	JsonBody(body): JsonBody<DowngradePlanBody>,
) -> ApiResult<Json<DowngradePlanResponse>> {
	downgrade_organization_plan(&pool, &ctx.user_id, &organization_id, body.reason)
		.await
		.map(Json)
}

/// The checks before a downgrade, in the TS order. Returns the plan the
/// organization leaves.
pub fn check_downgrade(
	plan: Option<&PlanRow>,
	credits: Option<&CreditsRow>,
	subscription: Option<&SubscriptionRow>,
) -> ApiResult<()> {
	match plan {
		None => return Err(org_errors::already_on_free("free")),
		Some(plan) if plan.plan_id == "free" || plan.plan_id == "payg" => {
			return Err(org_errors::already_on_free(&plan.plan_id));
		}
		Some(_) => {}
	}
	let (Some(_), Some(subscription)) = (credits, subscription) else {
		return Err(org_errors::billing_incomplete());
	};
	if let Some(polar_id) = &subscription.polar_subscription_id
		&& LIVE_POLAR_STATUSES.contains(&subscription.status.as_str())
	{
		return Err(org_errors::polar_still_active(
			polar_id,
			&subscription.status,
		));
	}
	Ok(())
}

/// The plan a downgrade lands on: Pay as you go while prepaid credits are
/// valid, else Free.
pub fn fallback_plan(credits: &CreditsRow, now: NaiveDateTime) -> PlanId {
	if has_active_prepaid(credits.prepaid_expires_at, now) {
		PlanId::Payg
	} else {
		PlanId::Free
	}
}

/// `downgradeOrganizationPlanController`.
pub async fn downgrade_organization_plan(
	pool: &PgPool,
	actor_user_id: &str,
	organization_id: &str,
	reason: Option<String>,
) -> ApiResult<DowngradePlanResponse> {
	let mut tx = pool.begin().await.map_err(ApiError::internal)?;
	db::lock_organization(&mut tx, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::organization_not_found(organization_id))?;

	let plan = db::lock_plan(&mut tx, organization_id)
		.await
		.map_err(ApiError::internal)?;
	let credits = db::lock_active_credits(&mut tx, organization_id)
		.await
		.map_err(ApiError::internal)?;
	let subscription = db::lock_subscription(&mut tx, organization_id)
		.await
		.map_err(ApiError::internal)?;
	check_downgrade(plan.as_ref(), credits.as_ref(), subscription.as_ref())?;
	let (Some(plan), Some(credits), Some(subscription)) = (plan, credits, subscription) else {
		return Err(org_errors::billing_incomplete());
	};

	let now = now_millis();
	let (plan_id, period_start, period_end) =
		downgrade_to_free(&mut tx, organization_id, &plan, &credits, now).await?;

	db::reset_subscription(
		&mut tx,
		&subscription.id,
		plan_id,
		period_start,
		period_end,
		now,
	)
	.await
	.map_err(ApiError::internal)?;

	AdminAuditEntry::new(
		actor_user_id,
		format!("organization.downgrade_to_{}", plan_id.as_str()),
		"organization",
	)
	.resource(organization_id)
	.organization(organization_id)
	.metadata(json!({
		"fromPlan": plan.plan_id,
		"toPlan": plan_id,
		"reason": reason,
	}))
	.write(&mut *tx)
	.await
	.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;

	Ok(DowngradePlanResponse {
		organization_id: organization_id.to_string(),
		previous_plan_id: plan.plan_id,
		plan_id,
	})
}

/// `downgradeOrgToFree`: records the paid period, moves the plan to Free
/// (or Pay as you go), re-applies the inbox cap and starts a fresh period
/// with the new allowance. Returns the new plan and period.
async fn downgrade_to_free(
	conn: &mut PgConnection,
	organization_id: &str,
	plan: &PlanRow,
	credits: &CreditsRow,
	now: NaiveDateTime,
) -> ApiResult<(PlanId, NaiveDateTime, NaiveDateTime)> {
	let fallback = fallback_plan(credits, now);
	if plan.plan_id == fallback.as_str() {
		return Ok((
			fallback,
			credits.current_period_start,
			credits.current_period_end,
		));
	}

	db::close_billing_period(
		conn,
		&ClosedPeriod {
			organization_id,
			plan_id: &plan.plan_id,
			period_start: credits.current_period_start,
			period_end: now.min(credits.current_period_end),
			included_emails: credits.monthly_credits,
			emails_used: credits.credits_used,
		},
	)
	.await
	.map_err(ApiError::internal)?;

	// changeOrgPlan / applyLimitsToOrgPlan.
	let current = plan
		.limits()
		.ok_or_else(|| org_errors::unknown_plan(&plan.plan_id))?;
	let next = apply_plan_change(Some(&current), fallback);
	db::update_plan(conn, &plan.id, &next, now)
		.await
		.map_err(ApiError::internal)?;
	if next.max_agent_inboxes != current.max_agent_inboxes {
		db::sync_inboxes_to_plan_cap(conn, organization_id, next.max_agent_inboxes, now)
			.await
			.map_err(ApiError::internal)?;
	}

	// refillCreditsFromPlan.
	let period_end = add_months_utc(now, 1);
	db::refill_credits(conn, &credits.id, next.monthly_emails, now, period_end, now)
		.await
		.map_err(ApiError::internal)?;
	db::insert_ledger(
		conn,
		&LedgerEntry {
			organization_id,
			credits_id: &credits.id,
			entry_type: "period_reset",
			delta: next.monthly_emails,
			balance_after: next.monthly_emails,
			reason: "Monthly credit reset (unused emails do not roll over)".to_string(),
		},
	)
	.await
	.map_err(ApiError::internal)?;

	Ok((fallback, now, period_end))
}

#[cfg(test)]
mod tests {
	use chrono::DateTime;

	use super::*;

	fn at(s: &str) -> NaiveDateTime {
		DateTime::parse_from_rfc3339(s).unwrap().naive_utc()
	}

	fn plan(plan_id: &str) -> PlanRow {
		PlanRow {
			id: "opl_1".into(),
			plan_id: plan_id.into(),
			monthly_emails: 50_000,
			daily_email_limit: None,
			overage_enabled: true,
			max_agent_inboxes: 5,
			max_webhooks: 5,
			max_custom_domains: 5,
			max_attachment_bytes: 5 * 1024 * 1024,
			data_retention_days: 45,
			dedicated_ip_count: 0,
			max_smtp_providers: 2,
		}
	}

	fn credits(prepaid_expires_at: Option<&str>) -> CreditsRow {
		CreditsRow {
			id: "ocr_1".into(),
			credits_used: 10,
			credits_remaining: 49_990,
			monthly_credits: 50_000,
			prepaid_credits: 0,
			prepaid_expires_at: prepaid_expires_at.map(at),
			status: "active".into(),
			current_period_start: at("2026-06-01T00:00:00Z"),
			current_period_end: at("2026-07-01T00:00:00Z"),
		}
	}

	fn subscription(polar: Option<&str>, status: &str) -> SubscriptionRow {
		SubscriptionRow {
			id: "osb_1".into(),
			status: status.into(),
			polar_subscription_id: polar.map(Into::into),
		}
	}

	#[test]
	fn refuses_free_incomplete_and_live_polar() {
		let free = check_downgrade(None, None, None).unwrap_err();
		assert_eq!(free.status.as_u16(), 409);
		assert_eq!(free.body.message, "Already on Free");
		assert_eq!(
			free.body.why.as_deref(),
			Some("Organization is on free, which has no subscription to remove")
		);
		let payg = check_downgrade(Some(&plan("payg")), None, None).unwrap_err();
		assert_eq!(
			payg.body.why.as_deref(),
			Some("Organization is on payg, which has no subscription to remove")
		);

		let pro = plan("individual");
		let incomplete = check_downgrade(Some(&pro), Some(&credits(None)), None).unwrap_err();
		assert_eq!(incomplete.body.message, "Billing records incomplete");

		for status in ["active", "past_due", "trialing"] {
			let sub = subscription(Some("polar_1"), status);
			let live = check_downgrade(Some(&pro), Some(&credits(None)), Some(&sub)).unwrap_err();
			assert_eq!(live.body.message, "Polar subscription still active");
		}
		let cancelled = subscription(Some("polar_1"), "cancelled");
		assert!(check_downgrade(Some(&pro), Some(&credits(None)), Some(&cancelled)).is_ok());
		let comped = subscription(None, "active");
		assert!(check_downgrade(Some(&pro), Some(&credits(None)), Some(&comped)).is_ok());
	}

	#[test]
	fn prepaid_credits_land_on_pay_as_you_go() {
		let now = at("2026-06-15T00:00:00Z");
		assert_eq!(fallback_plan(&credits(None), now), PlanId::Free);
		assert_eq!(
			fallback_plan(&credits(Some("2026-12-01T00:00:00Z")), now),
			PlanId::Payg
		);
		assert_eq!(
			fallback_plan(&credits(Some("2026-06-01T00:00:00Z")), now),
			PlanId::Free
		);
	}
}
