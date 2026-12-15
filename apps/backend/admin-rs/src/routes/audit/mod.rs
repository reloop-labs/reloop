//! audit routes, ported from `apps/backend/admin/src/routes/admin/`
//! `audit/audit.route.ts`, `audit/audit.controllers.ts`.

mod db;

use axum::{Json, Router, extract::State, routing::get};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::{IntoParams, OpenApi, ToSchema};

use self::db::AuditItem;
use crate::{
	extract::{QueryParams, default_page},
	state::AppState,
};

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(list_audit))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new().route("/v1/audit", get(list_audit))
}

/// `limit` (1..=200, default 50) and `offset` (0..=10,000, default 0).
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditQuery {
	pub limit: Option<i64>,
	pub offset: Option<i64>,
}

/// `AdminModel.auditResponse`.
#[derive(Debug, Serialize, ToSchema)]
pub struct AuditResponse {
	pub items: Vec<AuditItem>,
	pub total: i64,
}

/// List platform admin audit log
///
/// Every platform-admin action, newest first, with the acting admin's name
/// and email. Platform admin only (the session cookie of a `super-admin`).
#[utoipa::path(
	get,
	path = "/v1/audit",
	tag = "Admin",
	operation_id = "getApiAdminV1Audit",
	params(AuditQuery),
	responses(
		(status = 200, body = AuditResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_audit(
	AuthAdmin(_ctx): AuthAdmin,
	State(db): State<PgPool>,
	QueryParams(query): QueryParams<AuditQuery>,
) -> ApiResult<Json<AuditResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let (total, items) = tokio::try_join!(
		db::count_audit(&db),
		db::list_audit(&db, page.limit, page.offset)
	)
	.map_err(ApiError::internal)?;
	Ok(Json(AuditResponse { items, total }))
}
