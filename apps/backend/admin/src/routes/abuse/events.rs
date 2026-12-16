//! `GET /v1/abuse/events`.

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};

use super::{
	db::{self, EventFilters},
	models::{EventsQuery, EventsResponse},
};
use crate::{
	extract::{QueryParams, default_page},
	state::AppState,
};

/// List phishing and scam events
///
/// Every `abuse.suspected` event the platform recorded (API and SMTP send
/// checks, reputation escalations), newest first, with the evidence, links
/// and a text excerpt of the message. Filter by `organizationId`, `status`
/// (`open`, `dismissed`, `actioned`) and `severity`. Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/abuse/events",
	tag = "Admin",
	operation_id = "getApiAdminV1AbuseEvents",
	params(EventsQuery),
	responses(
		(status = 200, body = EventsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_abuse_events(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	QueryParams(query): QueryParams<EventsQuery>,
) -> ApiResult<Json<EventsResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let filters = EventFilters {
		organization_id: query
			.organization_id
			.map(|id| id.trim().to_string())
			.filter(|id| !id.is_empty()),
		status: query.status,
		severity: query.severity,
	};
	let (total, items) = tokio::try_join!(
		db::count_events(&state.db, &filters),
		db::list_events(&state.db, &filters, page.limit, page.offset),
	)
	.map_err(ApiError::internal)?;
	Ok(Json(EventsResponse { items, total }))
}
