//! `POST /v1/billing/checkout`: Pro or Growth through Polar, port of
//! `routes/billing/checkout`.
//!
//! An organization has one subscription. One that already pays through an
//! active (or trialing) Polar subscription changes plan on it:
//! - an upgrade applies now; Polar prorates and invoices the saved card at
//!   once (`invoice`), and the webhook moves the org up with this period's
//!   usage carried over;
//! - a downgrade is not offered (409): the customer cancels in the billing
//!   portal, keeps the paid plan until the period ends, then picks a plan.
//!
//! A past-due or paused subscription must be fixed in the portal first, so
//! a second subscription is never billed next to it. Everyone else gets a
//! new checkout.

use std::future::Future;

use axum::{Json, body::Bytes, extract::State};
use reloop_service::{ApiResult, auth::AuthSession, billing::is_checkout_plan_id, pricing::PlanId};

use crate::{
	billing_access, errors,
	models::billing::{CheckoutBody, CheckoutResponse},
	org_billing::{
		ensure_polar_customer_for_org, get_or_provision_org_billing_tx, is_downgrade,
		mark_held_subscription_gone,
	},
	polar::{BillingCtx, CheckoutInput, PolarBilling, PolarError, catalog, polar_failure},
	state::AppState,
	validate,
};

/// Create Polar checkout
///
/// Starts Polar checkout for Pro or Growth on the active organization.
#[utoipa::path(
	post,
	path = "/v1/billing/checkout",
	tag = "Billing",
	operation_id = "postApiCreditsV1BillingCheckout",
	request_body = crate::models::billing::CheckoutBody,
	responses(
		(status = 200, body = CheckoutResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 402, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 503, body = reloop_service::error::ApiErrorBody),
	),
	security(("cookieAuth" = []))
)]
pub async fn create_checkout(
	State(state): State<AppState>,
	AuthSession(ctx): AuthSession,
	body: Bytes,
) -> ApiResult<Json<CheckoutResponse>> {
	let body: CheckoutBody = validate::json_body(&body)?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let response = checkout(
		&BillingCtx::from_state(&state),
		organization_id,
		&body.plan_id,
		billing_access::require_billing_manager(&state.db, &ctx),
	)
	.await?;
	Ok(Json(response))
}

/// `canProratePolarPlanChange`.
pub fn can_prorate_polar_plan_change(
	current_plan: PlanId,
	polar_subscription_id: Option<&str>,
	status: &str,
) -> bool {
	polar_subscription_id.is_some()
		&& current_plan != PlanId::Free
		&& matches!(status, "active" | "trialing")
}

/// `hasLivePolarSubscription`: Polar may still bill the stored subscription.
pub fn has_live_polar_subscription(polar_subscription_id: Option<&str>, status: &str) -> bool {
	polar_subscription_id.is_some() && status != "cancelled"
}

/// `createCheckoutController`. `authorize` is the billing-role check, run
/// after the plan and `billing_disabled` checks and before any Polar call.
pub async fn checkout<P: PolarBilling>(
	ctx: &BillingCtx<'_, P>,
	organization_id: &str,
	plan_id: &str,
	authorize: impl Future<Output = ApiResult<()>>,
) -> ApiResult<CheckoutResponse> {
	// The TS body schema allowed only these two (422 from Elysia).
	let plan = PlanId::parse(plan_id)
		.filter(|_| is_checkout_plan_id(plan_id))
		.ok_or_else(|| validate::field_error("/planId", "Expected 'individual' or 'startup'"))?;
	if !ctx.polar.enabled() {
		return Err(errors::billing_disabled());
	}
	authorize.await?;

	let product_id = catalog::polar_product_id_for_plan(ctx.catalog, ctx.polar, plan)
		.await
		.map_err(polar_failure)?
		.ok_or_else(|| errors::polar_not_configured(Some(plan_id)))?;

	let billing = get_or_provision_org_billing_tx(ctx.db, organization_id)
		.await
		.map_err(errors::database_error)?;
	if billing.plan.plan_id == plan {
		return Err(errors::already_on_plan(plan_id));
	}
	if is_downgrade(billing.plan.plan_id, plan) {
		return Err(errors::downgrade_not_available(plan_id));
	}

	let subscription = &billing.subscription;
	let polar_subscription_id = subscription.polar_subscription_id.as_deref();
	if let Some(subscription_id) = polar_subscription_id.filter(|_| {
		can_prorate_polar_plan_change(
			billing.plan.plan_id,
			polar_subscription_id,
			&subscription.status,
		)
	}) {
		match ctx
			.polar
			.update_subscription(subscription_id, &product_id)
			.await
		{
			Ok(updated) => {
				return Ok(CheckoutResponse {
					url: ctx.success_url.to_string(),
					checkout_id: updated,
				});
			}
			Err(error) if error.is_payment_failed() => return Err(errors::polar_payment_failed()),
			// Polar no longer has the subscription (404): mark it ended so the
			// fresh checkout's subscription can be adopted (the webhook never
			// adopts a second one next to a live one), then check out.
			Err(PolarError::Http { status: 404, .. }) => {
				mark_held_subscription_gone(ctx.db, organization_id, subscription_id)
					.await
					.map_err(errors::database_error)?;
			}
			// A 422 about the subscription does not prove it is gone; a second
			// subscription would be billed next to it (the TS opened one).
			Err(error) if error.is_missing_subscription() => {
				tracing::warn!(
					organization_id,
					polar_subscription_id = subscription_id,
					"Polar refused the plan change on the held subscription"
				);
				return Err(errors::subscription_needs_attention(&subscription.status));
			}
			Err(error) => return Err(polar_failure(error)),
		}
	} else if has_live_polar_subscription(polar_subscription_id, &subscription.status) {
		return Err(errors::subscription_needs_attention(&subscription.status));
	}

	let customer_id = ensure_polar_customer_for_org(ctx.db, ctx.polar, organization_id)
		.await
		.map_err(reloop_service::ApiError::internal)?;
	let checkout = ctx
		.polar
		.create_checkout(&CheckoutInput {
			product_id,
			external_customer_id: organization_id.to_string(),
			customer_id,
			success_url: ctx.success_url.to_string(),
			return_url: Some(ctx.return_url.to_string()),
			metadata: vec![
				("organization_id".into(), organization_id.to_string()),
				("plan_id".into(), plan_id.to_string()),
			],
			price_cents: None,
			allow_discount_codes: None,
		})
		.await
		.map_err(polar_failure)?;
	Ok(CheckoutResponse {
		url: checkout.url,
		checkout_id: checkout.id,
	})
}

#[cfg(test)]
mod tests {
	use serde_json::Map;

	use super::*;
	use crate::{
		polar::{PolarProductRef, catalog::CatalogCache, tests::FakePolar},
		test_support::{ctx, lazy_db},
	};

	async fn allow() -> ApiResult<()> {
		Ok(())
	}

	async fn deny() -> ApiResult<()> {
		Err(errors::billing_forbidden())
	}

	#[tokio::test]
	async fn free_and_enterprise_cannot_be_bought() {
		let (db, catalog, polar) = (lazy_db(), CatalogCache::default(), FakePolar::enabled());
		for plan in ["free", "enterprise", "payg", "platinum"] {
			let e = checkout(&ctx(&db, &polar, &catalog), "org_1", plan, allow())
				.await
				.unwrap_err();
			assert_eq!(e.status.as_u16(), 422, "{plan}");
		}
		assert!(polar.log.lock().unwrap().is_empty());
	}

	#[tokio::test]
	async fn disabled_billing_answers_503() {
		let (db, catalog, polar) = (lazy_db(), CatalogCache::default(), FakePolar::default());
		let e = checkout(&ctx(&db, &polar, &catalog), "org_1", "individual", allow())
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 503);
		assert_eq!(e.body.message, "Hosted billing is disabled");
	}

	#[tokio::test]
	async fn a_missing_polar_product_answers_503() {
		let (db, catalog, polar) = (lazy_db(), CatalogCache::default(), FakePolar::enabled());
		let e = checkout(&ctx(&db, &polar, &catalog), "org_1", "individual", allow())
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 503);
		assert_eq!(e.body.message, "Polar product was not found");
	}

	#[tokio::test]
	async fn members_are_refused_before_polar_is_called() {
		let (db, catalog) = (lazy_db(), CatalogCache::default());
		let polar = FakePolar {
			products: vec![PolarProductRef {
				id: "prod_pro".into(),
				name: "Pro".into(),
				metadata: Map::new(),
			}],
			..FakePolar::enabled()
		};
		let e = checkout(&ctx(&db, &polar, &catalog), "org_1", "individual", deny())
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 403);
		assert!(polar.log.lock().unwrap().is_empty());
	}

	#[test]
	fn proration_needs_an_active_paid_subscription() {
		assert!(can_prorate_polar_plan_change(
			PlanId::Individual,
			Some("sub_1"),
			"active"
		));
		assert!(can_prorate_polar_plan_change(
			PlanId::Startup,
			Some("sub_1"),
			"trialing"
		));
		assert!(!can_prorate_polar_plan_change(PlanId::Free, None, "active"));
		assert!(!can_prorate_polar_plan_change(
			PlanId::Free,
			Some("sub_1"),
			"active"
		));
		assert!(!can_prorate_polar_plan_change(
			PlanId::Individual,
			Some("sub_1"),
			"past_due"
		));
	}

	#[test]
	fn live_subscriptions_block_a_second_checkout() {
		assert!(has_live_polar_subscription(Some("sub_1"), "past_due"));
		assert!(has_live_polar_subscription(Some("sub_1"), "paused"));
		assert!(!has_live_polar_subscription(Some("sub_1"), "cancelled"));
		assert!(!has_live_polar_subscription(None, "active"));
	}
}
