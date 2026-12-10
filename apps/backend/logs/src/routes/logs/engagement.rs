//! `GET /v1/engagement`: who opened and clicked, and when.

use axum::{
	Json,
	extract::{Query, State, rejection::QueryRejection},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};
use utoipa::IntoParams;

use crate::{
	app::AppState,
	db::{self, Dimension},
	engagement::{empty_heatmap, pick_best_time, resolve_time_zone},
	models::{BestTime, BestTimeSection, EngagementResponse},
	scope,
	validate::{self, EngagementParams},
};

/// Query documentation only; parsed by `validate::engagement_query`.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub struct EngagementQueryDoc {
	/// Events at or after (ISO 8601)
	#[param(format = DateTime)]
	start_date: Option<String>,
	/// Events at or before (ISO 8601)
	#[param(format = DateTime)]
	end_date: Option<String>,
	/// Only emails sent by this campaign
	campaign_id: Option<String>,
	/// IANA time zone for the best-time heatmap, e.g. Europe/Berlin, or a fixed offset such as +05:30. Defaults to UTC.
	tz: Option<String>,
}

/// Get engagement breakdown
///
/// Who opened and clicked: email clients and providers, devices and countries of human opens and clicks, plus a day-by-hour heatmap of first opens with the busiest send time. Apple Mail Privacy Protection prefetches and security scanners are counted separately as machine opens. Filter by date range or campaign.
#[utoipa::path(
	get,
	path = "/v1/engagement",
	tag = "Logs",
	operation_id = "getApiLogsV1Engagement",
	params(EngagementQueryDoc),
	responses(
		(status = 200, body = EngagementResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn engagement(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	params: Result<Query<EngagementParams>, QueryRejection>,
) -> ApiResult<Json<EngagementResponse>> {
	let Ok(Query(params)) = params else {
		return Err(validate::malformed_query());
	};
	let query = validate::engagement_query(params)?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let time_zone = resolve_time_zone(query.tz.as_deref());
	let db = &state.db;
	let scope = scope::email_scope(db, &ctx).await?;
	let scope = &scope;

	let (totals, clients, devices, countries, cells) = tokio::try_join!(
		db::engagement_totals(db, organization_id, scope, &query),
		db::engagement_buckets(db, organization_id, scope, &query, Dimension::Client),
		db::engagement_buckets(db, organization_id, scope, &query, Dimension::Device),
		db::engagement_buckets(db, organization_id, scope, &query, Dimension::Country),
		db::engagement_heatmap(db, organization_id, scope, &query, &time_zone),
	)
	.map_err(ApiError::internal)?;

	let mut heatmap = empty_heatmap();
	let mut sample_size = 0;
	for (day, hour, count) in cells {
		let (Ok(day), Ok(hour)) = (usize::try_from(day), usize::try_from(hour)) else {
			continue;
		};
		if let Some(cell) = heatmap.get_mut(day).and_then(|hours| hours.get_mut(hour)) {
			*cell = i64::from(count);
			sample_size += i64::from(count);
		}
	}
	let best = pick_best_time(&heatmap, sample_size).map(|(day, hour)| BestTime { day, hour });

	Ok(Json(EngagementResponse {
		object: "engagement",
		totals,
		clients,
		devices,
		countries,
		best_time: BestTimeSection {
			time_zone: time_zone.label().to_string(),
			heatmap,
			best,
			sample_size,
		},
	}))
}
