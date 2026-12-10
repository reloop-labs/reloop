//! `GET /v1/emails/stats`: daily (or hourly) send, delivery, bounce,
//! complaint and open counts, bucketed by UTC day or hour.

use axum::{
	Json,
	extract::{Query, State, rejection::QueryRejection},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};
use utoipa::IntoParams;

use crate::{
	app::AppState,
	db,
	models::{EmailStatsResponse, string_enum},
	scope,
	validate::{self, EmailStatsParams},
};

/// Query documentation only; parsed by `validate::email_stats_query`.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub struct EmailStatsQueryDoc {
	organization_id: Option<String>,
	/// A domain id or name; `all` for every domain
	domain_id: Option<String>,
	#[param(format = DateTime)]
	start_date: Option<String>,
	#[param(format = DateTime)]
	end_date: Option<String>,
	#[param(schema_with = interval_schema)]
	interval: Option<String>,
}

fn interval_schema() -> utoipa::openapi::Object {
	string_enum(&validate::STATS_INTERVALS)
}

/// Get Email Stats
///
/// Returns aggregated email statistics for charts.
#[utoipa::path(
	get,
	path = "/v1/emails/stats",
	tag = "Logs",
	operation_id = "getApiLogsV1EmailsStats",
	params(EmailStatsQueryDoc),
	responses(
		(status = 200, body = EmailStatsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn email_stats(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	params: Result<Query<EmailStatsParams>, QueryRejection>,
) -> ApiResult<Json<EmailStatsResponse>> {
	let Ok(Query(params)) = params else {
		return Err(validate::malformed_query());
	};
	let query = validate::email_stats_query(params)?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = scope::email_scope(&state.db, &ctx).await?;
	let rows = db::email_stats(&state.db, organization_id, &scope, &query)
		.await
		.map_err(ApiError::internal)?;
	Ok(Json(EmailStatsResponse::from_rows(rows)))
}
