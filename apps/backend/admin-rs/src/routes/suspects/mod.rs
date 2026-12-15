//! suspects routes, ported from `apps/backend/admin/src/routes/admin/`
//! `suspects/suspects.route.ts`, `suspects/suspects.controllers.ts`.

mod db;
mod models;

use axum::{Json, Router, extract::State, routing::get};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use utoipa::OpenApi;

use self::models::{ListQuery, SuspectItem, SuspectsListResponse};
use crate::{
	extract::{QueryParams, contains_pattern, default_page},
	models::{SuspectCategory, SuspectSeverity},
	state::AppState,
};

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(list_suspects))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new().route("/v1/suspects", get(list_suspects))
}

/// List all suspected spam/scam users and organizations
///
/// Users and organizations flagged as suspects, merged and ordered by the
/// latest suspect update (else creation). `status=active` (default) hides
/// banned users and suspended organizations. `stats` counts every suspect
/// under the status filter only. Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/suspects",
	tag = "Admin",
	operation_id = "getApiAdminV1Suspects",
	params(ListQuery),
	responses(
		(status = 200, body = SuspectsListResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_suspects(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	QueryParams(query): QueryParams<ListQuery>,
) -> ApiResult<Json<SuspectsListResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let pattern = query
		.q
		.as_deref()
		.filter(|q| !q.trim().is_empty())
		.map(contains_pattern);
	let status = query.status.unwrap_or_default().as_str();
	let filters = db::Filters {
		status,
		severity: query.severity.map(SuspectSeverity::as_str),
		category: query.category.map(SuspectCategory::as_str),
		pattern: pattern.as_deref(),
		kind: query.kind.unwrap_or_default().as_str(),
	};
	let (stats, total, rows) = tokio::try_join!(
		db::stats(&state.db, status),
		db::total(&state.db, &filters),
		db::page(&state.db, &filters, page.limit, page.offset),
	)
	.map_err(ApiError::internal)?;
	Ok(Json(SuspectsListResponse {
		items: rows.into_iter().map(SuspectItem::from).collect(),
		total,
		stats,
	}))
}
