//! `POST /v1/organizations/{organizationId}/convert-plan`
//! (`convert-plan.controllers.ts`).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{
	ApiError, ApiResult,
	auth::AuthAdmin,
	billing::add_months_utc,
	pricing::{PlanId, PlanLimits, apply_plan_change},
};
use serde_json::json;
use sqlx::PgPool;

use super::{
	billing,
	db::{self, LedgerEntry},
	errors as org_errors,
	models::{ConvertMode, ConvertPlanBody, ConvertPlanResponse},
};
use crate::{
	audit::{AdminAuditEntry, now_millis},
	errors,
	extract::JsonBody,
};

/// Convert organization to Pro (or higher)
///
/// Admin action to grant Pro/individual plan. Supports comped (free grant) vs paid (external payment). Blocks if already Pro+.
#[utoipa::path(
	post,
	path = "/v1/organizations/{organizationId}/convert-plan",
	tag = "Admin",
	operation_id = "postApiAdminV1OrganizationsByOrganizationIdConvert-plan",
	params(("organizationId" = String, Path)),
	request_body = ConvertPlanBody,
	responses(
		(status = 200, body = ConvertPlanResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn convert_plan(
	AuthAdmin(ctx): AuthAdmin,
	State(pool): State<PgPool>,
	Path(organization_id): Path<String>,
	JsonBody(body): JsonBody<ConvertPlanBody>,
) -> ApiResult<Json<ConvertPlanResponse>> {
	convert_organization_plan(&pool, &ctx.user_id, &organization_id, body)
		.await
		.map(Json)
}

/// The audit action: Pro keeps its historical name.
pub fn convert_action(target: PlanId) -> String {
	match target {
		PlanId::Individual => "organization.convert_to_pro".to_string(),
		other => format!("organization.convert_to_{}", other.as_str()),
	}
}

/// The ledger reason: the admin's reason if given (`||`, so an empty one
/// falls back too), else `Converted to <plan> (<mode>)`.
pub fn ledger_reason(reason: Option<&str>, target: PlanId, mode: ConvertMode) -> String {
	match reason {
		Some(reason) if !reason.is_empty() => reason.to_string(),
		_ => format!("Converted to {} ({})", target.as_str(), mode.as_str()),
	}
}

/// Refuses a conversion to the current plan or a lower one.
pub fn check_upgrade(current: PlanId, target: PlanId) -> ApiResult<()> {
	if current == target {
		return Err(org_errors::already_on_plan(target));
	}
	if billing::is_higher_or_equal(current, target) {
		return Err(org_errors::already_on_higher_plan(current, target));
	}
	Ok(())
}

fn response(
	organization_id: &str,
	previous: PlanId,
	next: PlanLimits,
	mode: ConvertMode,
) -> ConvertPlanResponse {
	ConvertPlanResponse {
		organization_id: organization_id.to_string(),
		previous_plan_id: previous,
		plan_id: next.plan_id,
		monthly_emails: next.monthly_emails,
		daily_email_limit: next.daily_email_limit,
		overage_enabled: next.overage_enabled,
		max_agent_inboxes: next.max_agent_inboxes,
		max_webhooks: next.max_webhooks,
		max_custom_domains: next.max_custom_domains,
		max_attachment_bytes: next.max_attachment_bytes,
		data_retention_days: next.data_retention_days,
		dedicated_ip_count: next.dedicated_ip_count,
		mode,
	}
}

/// `convertOrganizationPlanController`. The plan, credits and subscription
/// rows are read and locked inside the transaction (TS read the plan
/// before it, so two conversions could race).
pub async fn convert_organization_plan(
	pool: &PgPool,
	actor_user_id: &str,
	organization_id: &str,
	body: ConvertPlanBody,
) -> ApiResult<ConvertPlanResponse> {
	let target = body.target_plan_id.unwrap_or_default().plan();
	let mode = body.mode.unwrap_or_default();
	let now = now_millis();

	let mut tx = pool.begin().await.map_err(ApiError::internal)?;
	db::lock_organization(&mut tx, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::organization_not_found(organization_id))?;

	let current_row = db::lock_plan(&mut tx, organization_id)
		.await
		.map_err(ApiError::internal)?;
	let current_limits = match &current_row {
		Some(row) => Some(
			row.limits()
				.ok_or_else(|| org_errors::unknown_plan(&row.plan_id))?,
		),
		None => None,
	};
	let current_plan = current_limits.as_ref().map_or(PlanId::Free, |l| l.plan_id);
	check_upgrade(current_plan, target)?;

	let next = apply_plan_change(current_limits.as_ref(), target);
	match &current_row {
		Some(row) => db::update_plan(&mut tx, &row.id, &next, now).await,
		None => db::insert_plan(&mut tx, organization_id, &next, now).await,
	}
	.map_err(ApiError::internal)?;

	// Suspend inboxes over a lower cap / restore them on a higher one.
	db::sync_inboxes_to_plan_cap(&mut tx, organization_id, next.max_agent_inboxes, now)
		.await
		.map_err(ApiError::internal)?;

	let credits = db::lock_credits(&mut tx, organization_id)
		.await
		.map_err(ApiError::internal)?;
	match credits {
		None => {
			let period_end = add_months_utc(now, 1);
			let credits_id = db::insert_credits(
				&mut tx,
				organization_id,
				next.monthly_emails,
				now,
				period_end,
			)
			.await
			.map_err(ApiError::internal)?;
			db::insert_ledger(
				&mut tx,
				&LedgerEntry {
					organization_id,
					credits_id: &credits_id,
					entry_type: "credit_purchased",
					delta: next.monthly_emails,
					balance_after: next.monthly_emails,
					reason: format!(
						"Converted to {} ({}) – initial quota",
						target.as_str(),
						mode.as_str()
					),
				},
			)
			.await
			.map_err(ApiError::internal)?;
		}
		Some(credits) => {
			let remaining = (next.monthly_emails - i64::from(credits.credits_used)).max(0);
			db::set_credit_allowance(&mut tx, &credits.id, next.monthly_emails, remaining, now)
				.await
				.map_err(ApiError::internal)?;
			db::insert_ledger(
				&mut tx,
				&LedgerEntry {
					organization_id,
					credits_id: &credits.id,
					entry_type: "plan_change",
					delta: remaining - i64::from(credits.credits_remaining),
					balance_after: remaining,
					reason: ledger_reason(body.reason.as_deref(), target, mode),
				},
			)
			.await
			.map_err(ApiError::internal)?;
		}
	}

	match db::lock_subscription(&mut tx, organization_id)
		.await
		.map_err(ApiError::internal)?
	{
		Some(sub) => db::activate_subscription(&mut tx, &sub.id, target, now).await,
		None => {
			let period_end = add_months_utc(now, 1);
			db::insert_subscription(&mut tx, organization_id, target, now, period_end).await
		}
	}
	.map_err(ApiError::internal)?;

	AdminAuditEntry::new(actor_user_id, convert_action(target), "organization")
		.resource(organization_id)
		.organization(organization_id)
		.metadata(json!({
			"fromPlan": current_plan,
			"toPlan": target,
			"mode": mode,
			"reason": body.reason,
		}))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;

	Ok(response(organization_id, current_plan, next, mode))
}

#[cfg(test)]
mod tests {
	use reloop_service::pricing::get_plan_limits;
	use serde_json::json;

	use super::*;

	#[test]
	fn only_upgrades_are_allowed() {
		use PlanId::*;
		assert!(check_upgrade(Free, Individual).is_ok());
		assert!(check_upgrade(Payg, Individual).is_ok());
		assert!(check_upgrade(Individual, Enterprise).is_ok());
		let same = check_upgrade(Startup, Startup).unwrap_err();
		assert_eq!(same.status.as_u16(), 409);
		assert_eq!(same.body.message, "Already on startup");
		let lower = check_upgrade(Enterprise, Individual).unwrap_err();
		assert_eq!(lower.body.message, "Already on a higher plan");
		assert_eq!(
			lower.body.why.as_deref(),
			Some("Organization is on enterprise which is higher than individual")
		);
	}

	#[test]
	fn actions_and_reasons() {
		assert_eq!(
			convert_action(PlanId::Individual),
			"organization.convert_to_pro"
		);
		assert_eq!(
			convert_action(PlanId::Startup),
			"organization.convert_to_startup"
		);
		assert_eq!(
			ledger_reason(None, PlanId::Individual, ConvertMode::Paid),
			"Converted to individual (paid)"
		);
		assert_eq!(
			ledger_reason(Some(""), PlanId::Startup, ConvertMode::Comped),
			"Converted to startup (comped)"
		);
		assert_eq!(
			ledger_reason(Some("deal"), PlanId::Startup, ConvertMode::Comped),
			"deal"
		);
	}

	#[test]
	fn body_defaults_and_response_shape() {
		let body: ConvertPlanBody = serde_json::from_value(json!({})).unwrap();
		assert_eq!(
			body.target_plan_id.unwrap_or_default().plan(),
			PlanId::Individual
		);
		assert_eq!(body.mode.unwrap_or_default(), ConvertMode::Comped);
		assert!(
			serde_json::from_value::<ConvertPlanBody>(json!({ "targetPlanId": "free" })).is_err()
		);

		let value = serde_json::to_value(response(
			"org_1",
			PlanId::Free,
			get_plan_limits(PlanId::Individual),
			ConvertMode::Comped,
		))
		.unwrap();
		assert_eq!(
			value,
			json!({
				"organizationId": "org_1", "previousPlanId": "free", "planId": "individual",
				"monthlyEmails": 50000, "dailyEmailLimit": null, "overageEnabled": true,
				"maxAgentInboxes": 5, "maxWebhooks": 5, "maxCustomDomains": 5,
				"maxAttachmentBytes": 5242880, "dataRetentionDays": 45, "dedicatedIpCount": 0,
				"mode": "comped"
			})
		);
	}
}
