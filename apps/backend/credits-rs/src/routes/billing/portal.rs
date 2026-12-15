//! `POST /v1/billing/portal`: a Polar customer portal session, port of
//! `routes/billing/subscription/portal`.

use std::future::Future;

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::AuthSession};

use crate::{
	billing_access, errors,
	models::billing::PortalResponse,
	org_billing::ensure_polar_customer_for_org,
	polar::{BillingCtx, PolarBilling, polar_failure},
	state::AppState,
};

/// Open Polar customer portal
///
/// Creates a Polar customer portal session for invoices and payment methods.
#[utoipa::path(
	post,
	path = "/v1/billing/portal",
	tag = "Billing",
	operation_id = "postApiCreditsV1BillingPortal",
	responses(
		(status = 200, body = PortalResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 503, body = reloop_service::error::ApiErrorBody),
	),
	security(("cookieAuth" = []))
)]
pub async fn create_portal(
	State(state): State<AppState>,
	AuthSession(ctx): AuthSession,
) -> ApiResult<Json<PortalResponse>> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let response = portal(
		&BillingCtx::from_state(&state),
		organization_id,
		billing_access::require_billing_manager(&state.db, &ctx),
	)
	.await?;
	Ok(Json(response))
}

async fn customer_id<P: PolarBilling>(
	ctx: &BillingCtx<'_, P>,
	organization_id: &str,
) -> ApiResult<String> {
	ensure_polar_customer_for_org(ctx.db, ctx.polar, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::polar_customer_missing(organization_id))
}

/// `createPortalController`. A customer deleted in Polar is looked up (or
/// recreated) once more before giving up.
pub async fn portal<P: PolarBilling>(
	ctx: &BillingCtx<'_, P>,
	organization_id: &str,
	authorize: impl Future<Output = ApiResult<()>>,
) -> ApiResult<PortalResponse> {
	if !ctx.polar.enabled() {
		return Err(errors::billing_disabled());
	}
	authorize.await?;

	let first = customer_id(ctx, organization_id).await?;
	match ctx.polar.create_customer_portal(&first).await {
		Ok(portal) => Ok(PortalResponse { url: portal.url }),
		Err(error) if error.is_missing_customer() => {
			let retry = customer_id(ctx, organization_id).await?;
			let portal = ctx
				.polar
				.create_customer_portal(&retry)
				.await
				.map_err(polar_failure)?;
			Ok(PortalResponse { url: portal.url })
		}
		Err(error) => Err(polar_failure(error)),
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		polar::{catalog::CatalogCache, tests::FakePolar},
		test_support::{ctx, lazy_db, local_db},
	};

	async fn allow() -> ApiResult<()> {
		Ok(())
	}

	#[tokio::test]
	async fn disabled_billing_answers_503() {
		let (db, catalog, polar) = (lazy_db(), CatalogCache::default(), FakePolar::default());
		let e = portal(&ctx(&db, &polar, &catalog), "org_1", allow())
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 503);
	}

	#[tokio::test]
	async fn members_and_outsiders_cannot_open_the_portal() {
		let (db, catalog, polar) = (lazy_db(), CatalogCache::default(), FakePolar::enabled());
		let e = portal(&ctx(&db, &polar, &catalog), "org_1", async {
			Err(errors::billing_forbidden())
		})
		.await
		.unwrap_err();
		assert_eq!(e.status.as_u16(), 403);
		assert!(polar.log.lock().unwrap().is_empty());
	}

	/// A customer Polar deleted is fetched again once; an org without a
	/// billing email gets 409.
	#[tokio::test]
	async fn deleted_customers_are_retried_once() {
		let Some(db) = local_db().await else {
			return;
		};
		let catalog = CatalogCache::default();
		let mut tx = db.begin().await.unwrap();
		let org = format!("org_test_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO organization (id, name, slug, billing_email, created_at, updated_at) \
			 VALUES ($1, $1, $1, 'billing@example.test', now(), now())",
		)
		.bind(&org)
		.execute(&mut *tx)
		.await
		.unwrap();
		tx.commit().await.unwrap();

		let polar = FakePolar {
			customer_id: Some(format!("cus_{org}")),
			portal_missing_customer: std::sync::Mutex::new(1),
			..FakePolar::enabled()
		};
		let result = portal(&ctx(&db, &polar, &catalog), &org, allow()).await;
		let missing = portal(
			&ctx(&db, &polar, &catalog),
			&format!("org_none_{}", cuid2::create_id()),
			allow(),
		)
		.await;
		sqlx::query("DELETE FROM organization WHERE id = $1")
			.bind(&org)
			.execute(&db)
			.await
			.unwrap();
		assert_eq!(
			result.unwrap().url,
			format!("https://polar.test/portal/cus_{org}")
		);
		assert_eq!(polar.calls("create_customer_portal"), 2);
		assert_eq!(missing.unwrap_err().status.as_u16(), 409);
	}
}
