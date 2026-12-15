//! This service's errors, a port of `error/credits.error-response.ts`
//! (`CreditErrors`): same statuses, messages, `why` and `fix`. The
//! `AuthErrors` come from the auth extractors in `reloop-service`.
//!
//! Not ported because no request could reach them: `insufficientCredits`
//! (never thrown by the TS) and `invalidCheckoutPlan` (Elysia's body schema
//! answered 422 first, as `validate` does here).
//!
//! Deliberate change: `database_error` and `topup_failed` no longer put the
//! raw database error in `why` (the TS did, leaking SQL and hostnames). The
//! cause is logged; the response says what failed.

use reloop_service::ApiError;

pub fn credits_not_found(organization_id: &str) -> ApiError {
	ApiError::new(404, "Credits ledger not found")
		.why(format!(
			"No credit records or active plan found for organization ID {organization_id}."
		))
		.fix("Ensure the organization has been provisioned and has a subscription set up.")
}

/// `amount` as the caller sent it (JSON number text), e.g. `-5` or `1.5`.
pub fn invalid_amount(amount: &str) -> ApiError {
	ApiError::new(400, "Invalid top-up amount")
		.why(format!(
			"The specified top-up amount {amount} is invalid (must be a positive number)."
		))
		.fix("Specify an amount greater than zero.")
}

/// The cause is logged, not returned.
pub fn topup_failed(organization_id: &str, error: impl std::fmt::Display) -> ApiError {
	tracing::error!(organization_id, error = %error, "Credit top-up failed");
	ApiError::new(500, "Credit top-up failed")
		.why(format!(
			"An error occurred while adding credits to organization {organization_id}."
		))
		.fix("Please verify database connection and credentials, and try again.")
}

/// The cause is logged, not returned.
pub fn database_error(error: impl std::fmt::Display) -> ApiError {
	tracing::error!(error = %error, "Database operation failed");
	ApiError::new(500, "Database operation failed")
		.why("The database could not complete the request.")
		.fix("Please try again later or contact support if the issue persists.")
}

pub fn billing_disabled() -> ApiError {
	ApiError::new(503, "Hosted billing is disabled")
		.why("This Reloop instance is not connected to Polar checkout.")
		.fix("Self-host has no Reloop Cloud subscription. On Reloop Cloud, enable BILLING_ENABLED and Polar credentials.")
}

pub fn polar_not_configured(plan_id: Option<&str>) -> ApiError {
	let why = match plan_id {
		Some(plan_id) => format!("No Polar subscription product maps to the {plan_id} plan."),
		None => "No Polar subscription products could be loaded.".to_string(),
	};
	ApiError::new(503, "Polar product was not found")
		.why(why)
		.fix("In Polar, create a recurring product named Pro or Growth, or set metadata plan_id to individual/startup.")
}

pub fn already_on_plan(plan_id: &str) -> ApiError {
	ApiError::new(409, "Already on this plan")
		.why(format!(
			"This organization is already on the {plan_id} plan."
		))
		.fix("Pick a different plan or manage billing in the customer portal.")
}

/// Checkout to a cheaper plan: downgrades are not offered.
pub fn downgrade_not_available(plan_id: &str) -> ApiError {
	ApiError::new(409, "Downgrades aren't available")
		.why(format!(
			"Moving to the cheaper {plan_id} plan is not offered as a plan change."
		))
		.fix("Cancel your subscription in the billing portal; it stays active until the end of the billing period, then choose a new plan.")
}

pub fn polar_customer_missing(organization_id: &str) -> ApiError {
	ApiError::new(409, "Billing customer is not ready")
		.why(format!(
			"Organization {organization_id} does not have a Polar customer yet."
		))
		.fix("Add a billing email on the organization and try again.")
}

pub fn polar_payment_failed() -> ApiError {
	ApiError::new(402, "Payment for this plan change failed")
		.why("Polar could not charge the remaining balance on the card on file.")
		.fix("Open Manage billing, update the payment method, then try the upgrade again.")
}

/// `emails` as the caller sent it (JSON number text).
pub fn invalid_credit_pack(emails: &str) -> ApiError {
	ApiError::new(400, "Invalid credit pack size")
		.why(format!("{emails} is not a credit pack size we sell."))
		.fix("Choose between 3,000 and 100,000 emails, in steps of 1,000.")
}

pub fn credits_product_not_configured() -> ApiError {
	ApiError::new(503, "Polar credits product was not found")
		.why("No one-time Polar product is set up for email credits.")
		.fix("In Polar, create a one-time product with metadata reloop_kind=credits, or set POLAR_CREDITS_PRODUCT_ID.")
}

pub fn billing_forbidden() -> ApiError {
	ApiError::new(403, "Only owners and admins can manage billing")
		.why("Changing the plan, buying credits and opening the billing portal can charge or cancel the organization's subscription.")
		.fix("Ask an owner or admin of this organization to make the change.")
}

pub fn subscription_needs_attention(status: &str) -> ApiError {
	ApiError::new(409, "Your subscription needs attention first")
		.why(format!(
			"The organization already has a Polar subscription with status \"{status}\". Starting another checkout would bill a second subscription."
		))
		.fix("Open the billing portal to update the payment method, then change the plan.")
}

pub fn webhook_in_progress() -> ApiError {
	ApiError::new(409, "This Polar webhook is already being processed")
		.why("Another attempt with the same webhook-id is still running.")
		.fix("Polar retries automatically; no action is needed.")
}

pub fn webhook_invalid() -> ApiError {
	ApiError::new(403, "Invalid Polar webhook signature")
		.why("The webhook payload could not be verified.")
		.fix("Confirm POLAR_WEBHOOK_SECRET matches the Polar endpoint secret.")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn messages_match_typescript() {
		let e = subscription_needs_attention("past_due");
		assert_eq!(e.status.as_u16(), 409);
		assert_eq!(
			e.body.why.as_deref(),
			Some(
				"The organization already has a Polar subscription with status \"past_due\". Starting another checkout would bill a second subscription."
			)
		);
		assert_eq!(
			polar_not_configured(Some("startup")).body.why.as_deref(),
			Some("No Polar subscription product maps to the startup plan.")
		);
		assert_eq!(webhook_invalid().status.as_u16(), 403);
		assert_eq!(polar_payment_failed().status.as_u16(), 402);
		assert_eq!(
			invalid_credit_pack("3500").body.why.as_deref(),
			Some("3500 is not a credit pack size we sell.")
		);
	}

	#[test]
	fn database_errors_do_not_leak_the_cause() {
		let e = database_error("relation \"x\" does not exist at db.internal:5432");
		assert!(!e.body.why.unwrap_or_default().contains("db.internal"));
		let e = topup_failed("org_1", "password authentication failed");
		assert!(!e.body.why.unwrap_or_default().contains("password"));
	}
}
