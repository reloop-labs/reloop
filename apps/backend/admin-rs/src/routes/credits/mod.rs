//! credits routes, ported from `apps/backend/admin/src/routes/admin/`
//! `credits/credits.route.ts`, `credits/credits.controllers.ts`.

mod db;
mod models;
#[cfg(test)]
mod tests;
mod topup;

use axum::{
	Json, Router,
	extract::{Path, State},
	routing::{get, post},
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use sqlx::PgPool;
use utoipa::OpenApi;

use self::models::{CreditsBalance, CreditsDetailResponse};
use self::topup::__path_topup_credits;
pub use self::topup::topup_credits;
use crate::{errors, state::AppState};

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(get_credits, topup_credits))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/credits/{organizationId}", get(get_credits))
		.route("/v1/credits/topup", post(topup_credits))
}

/// Get organization credits and ledger
///
/// The organization's credit balance (null when it has no credits row) and
/// its 50 newest ledger entries. Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/credits/{organizationId}",
	tag = "Admin",
	operation_id = "getApiAdminV1CreditsByOrganizationId",
	params(("organizationId" = String, Path)),
	responses(
		(status = 200, body = CreditsDetailResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_credits(
	AuthAdmin(_ctx): AuthAdmin,
	State(pool): State<PgPool>,
	Path(organization_id): Path<String>,
) -> ApiResult<Json<CreditsDetailResponse>> {
	let name = db::organization_name(&pool, &organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::organization_not_found(&organization_id))?;
	let (credits, ledger) = tokio::try_join!(
		db::credits(&pool, &organization_id),
		db::ledger(&pool, &organization_id),
	)
	.map_err(ApiError::internal)?;
	let balance = credits.map(|c| CreditsBalance {
		organization_id: organization_id.clone(),
		organization_name: name,
		credits_used: c.credits_used,
		credits_remaining: c.credits_remaining,
		monthly_credits: c.monthly_credits,
		status: c.status,
		current_period_start: c.current_period_start,
		current_period_end: c.current_period_end,
	});
	Ok(Json(CreditsDetailResponse { balance, ledger }))
}
