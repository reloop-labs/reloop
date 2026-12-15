//! Errors only the organizations routes return, worded as the TS
//! controllers (`convert-plan.controllers.ts`, `downgrade-plan.controllers.ts`).

use reloop_service::{ApiError, pricing::PlanId};

pub fn already_on_plan(plan: PlanId) -> ApiError {
	ApiError::new(409, format!("Already on {}", plan.as_str()))
		.why(format!("Organization is already on plan {}", plan.as_str()))
		.fix("No action needed")
}

pub fn already_on_higher_plan(current: PlanId, target: PlanId) -> ApiError {
	ApiError::new(409, "Already on a higher plan")
		.why(format!(
			"Organization is on {} which is higher than {}",
			current.as_str(),
			target.as_str()
		))
		.fix("Downgrade is not allowed via this endpoint")
}

pub fn already_on_free(plan_id: &str) -> ApiError {
	ApiError::new(409, "Already on Free")
		.why(format!(
			"Organization is on {plan_id}, which has no subscription to remove"
		))
		.fix("No action needed")
}

pub fn billing_incomplete() -> ApiError {
	ApiError::new(409, "Billing records incomplete")
		.why("Organization has a plan but no active credits or subscription row")
		.fix("Open the organization in the dashboard once to provision billing, then retry")
}

pub fn polar_still_active(polar_subscription_id: &str, status: &str) -> ApiError {
	ApiError::new(409, "Polar subscription still active")
		.why(format!(
			"Polar subscription {polar_subscription_id} is {status}; downgrading here would keep charging the customer"
		))
		.fix("Cancel or revoke the subscription in Polar. Its webhook moves the organization to Free")
}

/// The stored plan id is not in the catalog (a Postgres enum value added
/// before the pricing package learned it).
pub fn unknown_plan(plan_id: &str) -> ApiError {
	ApiError::internal(format!("organization_plan has unknown plan_id {plan_id}"))
}
