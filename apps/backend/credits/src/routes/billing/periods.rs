//! `GET /v1/billing/periods`: the organization's closed billing periods,
//! port of `routes/billing/invoices/periods.route.ts`.

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth, billing::iso};

use crate::{db::billing as db, errors, models::billing::BillingPeriodItem, state::AppState};

/// List closed billing periods
///
/// Returns saved monthly usage snapshots for the active organization.
#[utoipa::path(
	get,
	path = "/v1/billing/periods",
	tag = "Billing",
	operation_id = "getApiCreditsV1BillingPeriods",
	responses(
		(status = 200, body = Vec<BillingPeriodItem>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []), ("cookieAuth" = []))
)]
pub async fn list_periods(
	State(state): State<AppState>,
	Auth(ctx): Auth,
) -> ApiResult<Json<Vec<BillingPeriodItem>>> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let rows = db::list_billing_periods(&state.db, organization_id)
		.await
		.map_err(errors::database_error)?;
	Ok(Json(
		rows.into_iter()
			.map(|row| BillingPeriodItem {
				id: row.id,
				plan_id: row.plan_id,
				period_start: iso(row.period_start),
				period_end: iso(row.period_end),
				included_emails: row.included_emails.into(),
				emails_used: row.emails_used.into(),
				emails_overage: row.emails_overage.into(),
			})
			.collect(),
	))
}
