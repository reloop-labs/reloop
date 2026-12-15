//! `POST /v1/billing/credits/checkout`: a one-time Polar checkout for a
//! pay-as-you-go email credit pack, port of `routes/billing/credits-checkout`.
//!
//! The price is fixed here in exact integer cents; the webhook grants by
//! the amount actually paid, so discount codes are turned off.

use std::future::Future;

use axum::{Json, body::Bytes, extract::State};
use reloop_service::{
	ApiError, ApiResult,
	auth::AuthSession,
	billing::{credit_pack_price_cents, is_valid_credit_pack_size},
};

use crate::{
	billing_access, errors,
	models::billing::{CheckoutResponse, CreditsCheckoutBody},
	org_billing::ensure_polar_customer_for_org,
	polar::{BillingCtx, CheckoutInput, PolarBilling, catalog, polar_failure},
	state::AppState,
	validate,
};

/// Buy email credits
///
/// Starts a one-time Polar checkout for a pay-as-you-go email credit pack.
#[utoipa::path(
	post,
	path = "/v1/billing/credits/checkout",
	tag = "Billing",
	operation_id = "postApiCreditsV1BillingCreditsCheckout",
	request_body = crate::models::billing::CreditsCheckoutBody,
	responses(
		(status = 200, body = CheckoutResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 503, body = reloop_service::error::ApiErrorBody),
	),
	security(("cookieAuth" = []))
)]
pub async fn create_credits_checkout(
	State(state): State<AppState>,
	AuthSession(ctx): AuthSession,
	body: Bytes,
) -> ApiResult<Json<CheckoutResponse>> {
	let body: CreditsCheckoutBody = validate::json_body(&body)?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let response = credits_checkout(
		&BillingCtx::from_state(&state),
		organization_id,
		&body.emails,
		billing_access::require_billing_manager(&state.db, &ctx),
	)
	.await?;
	Ok(Json(response))
}

/// `createCreditsCheckoutController`.
pub async fn credits_checkout<P: PolarBilling>(
	ctx: &BillingCtx<'_, P>,
	organization_id: &str,
	emails: &serde_json::Number,
	authorize: impl Future<Output = ApiResult<()>>,
) -> ApiResult<CheckoutResponse> {
	// The TS body schema: an integer ≥ 1 (422 from Elysia).
	let count = validate::integer(emails)
		.ok_or_else(|| validate::field_error("/emails", "Expected integer"))?;
	if count < 1 {
		return Err(validate::field_error(
			"/emails",
			"Expected integer to be greater or equal to 1",
		));
	}
	if !is_valid_credit_pack_size(count) {
		return Err(errors::invalid_credit_pack(&count.to_string()));
	}
	if !ctx.polar.enabled() {
		return Err(errors::billing_disabled());
	}
	authorize.await?;

	let product_id =
		catalog::polar_credits_product_id(ctx.catalog, ctx.polar, ctx.credits_product_id)
			.await
			.map_err(polar_failure)?
			.ok_or_else(errors::credits_product_not_configured)?;

	let customer_id = ensure_polar_customer_for_org(ctx.db, ctx.polar, organization_id)
		.await
		.map_err(ApiError::internal)?;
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
				("kind".into(), "credits".into()),
				("emails".into(), count.to_string()),
			],
			price_cents: Some(credit_pack_price_cents(count)),
			allow_discount_codes: Some(false),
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
	use serde_json::{Number, json};

	use super::*;
	use crate::{
		polar::{PolarProductRef, catalog::CatalogCache, tests::FakePolar},
		test_support::{ctx, lazy_db, local_db},
	};

	fn n(s: &str) -> Number {
		serde_json::from_str(s).unwrap()
	}

	async fn allow() -> ApiResult<()> {
		Ok(())
	}

	async fn deny() -> ApiResult<()> {
		Err(errors::billing_forbidden())
	}

	fn credits_product() -> PolarProductRef {
		PolarProductRef {
			id: "prod_credits".into(),
			name: "Credits".into(),
			metadata: json!({ "reloop_kind": "credits" })
				.as_object()
				.cloned()
				.unwrap(),
		}
	}

	#[tokio::test]
	async fn pack_sizes_we_do_not_sell_are_refused() {
		let (db, catalog, polar) = (lazy_db(), CatalogCache::default(), FakePolar::enabled());
		let c = ctx(&db, &polar, &catalog);
		let e = credits_checkout(&c, "org_1", &n("7"), allow())
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 400);
		assert_eq!(
			e.body.why.as_deref(),
			Some("7 is not a credit pack size we sell.")
		);
		let e = credits_checkout(&c, "org_1", &n("10500"), allow())
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 400);
		for bad in ["0", "-3000", "3000.5"] {
			let e = credits_checkout(&c, "org_1", &n(bad), allow())
				.await
				.unwrap_err();
			assert_eq!(e.status.as_u16(), 422, "{bad}");
		}
	}

	#[tokio::test]
	async fn disabled_billing_answers_503() {
		let (db, catalog, polar) = (lazy_db(), CatalogCache::default(), FakePolar::default());
		let e = credits_checkout(&ctx(&db, &polar, &catalog), "org_1", &n("10000"), allow())
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 503);
	}

	#[tokio::test]
	async fn a_missing_credits_product_answers_503() {
		let (db, catalog) = (lazy_db(), CatalogCache::default());
		let polar = FakePolar {
			one_time_products: vec![PolarProductRef {
				id: "prod_other".into(),
				name: "Sticker".into(),
				metadata: Default::default(),
			}],
			..FakePolar::enabled()
		};
		let e = credits_checkout(&ctx(&db, &polar, &catalog), "org_1", &n("10000"), allow())
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 503);
		assert_eq!(e.body.message, "Polar credits product was not found");
	}

	#[tokio::test]
	async fn members_cannot_buy_credits() {
		let (db, catalog) = (lazy_db(), CatalogCache::default());
		let polar = FakePolar {
			one_time_products: vec![credits_product()],
			..FakePolar::enabled()
		};
		let e = credits_checkout(&ctx(&db, &polar, &catalog), "org_1", &n("10000"), deny())
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 403);
		assert!(polar.log.lock().unwrap().is_empty());
	}

	/// The checkout Polar gets: fixed price in cents, no discount codes,
	/// metadata the webhook reads back. Needs the local Postgres for the
	/// billing contact lookup.
	#[tokio::test]
	async fn checkouts_are_priced_exactly_and_never_discounted() {
		let Some(db) = local_db().await else {
			return;
		};
		let catalog = CatalogCache::default();
		let polar = FakePolar {
			one_time_products: vec![credits_product()],
			..FakePolar::enabled()
		};
		// No organization row: no billing contact, so no Polar customer.
		let org = format!("org_test_{}", cuid2::create_id());
		let response = credits_checkout(&ctx(&db, &polar, &catalog), &org, &n("10000"), allow())
			.await
			.unwrap();
		assert_eq!(response.checkout_id, "chk_1");
		let sent = polar.checkouts.lock().unwrap()[0].clone();
		assert_eq!(sent.product_id, "prod_credits");
		assert_eq!(sent.price_cents, Some(500));
		assert_eq!(sent.allow_discount_codes, Some(false));
		assert_eq!(sent.customer_id, None);
		assert_eq!(sent.external_customer_id, org);
		assert!(sent.metadata.contains(&("kind".into(), "credits".into())));
		assert!(sent.metadata.contains(&("emails".into(), "10000".into())));
	}
}
