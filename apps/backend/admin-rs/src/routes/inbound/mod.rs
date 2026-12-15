//! inbound routes, ported from `apps/backend/admin/src/routes/admin/`
//! `inbound/inbound.route.ts`, `inbound/inbound.controllers.ts`.

mod db;
mod models;

use axum::{
	Json, Router,
	extract::{Path, State},
	routing::get,
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use utoipa::OpenApi;

use self::models::{
	INBOUND_STATUSES, InboundEmailDetail, InboundEmailItem, InboundEmailsResponse, ListQuery,
};
use crate::{
	audit::AdminAuditEntry,
	extract::{QueryParams, check_query_length, contains_pattern_untrimmed, default_page},
	state::AppState,
};

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(list_inbound, get_inbound))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/inbound", get(list_inbound))
		.route("/v1/inbound/{emailId}", get(get_inbound))
}

/// List inbound emails across organizations
///
/// Received mail across organizations, newest first, with attachment
/// metadata (no bodies). Filter by organization or status, or search sender,
/// subject, recipients and mailbox. Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/inbound",
	tag = "Admin",
	operation_id = "getApiAdminV1Inbound",
	params(ListQuery),
	responses(
		(status = 200, body = InboundEmailsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_inbound(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	QueryParams(query): QueryParams<ListQuery>,
) -> ApiResult<Json<InboundEmailsResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let q = query.q.as_deref().filter(|q| !q.is_empty());
	if let Some(q) = q {
		check_query_length(q)?;
	}
	let pattern = q.map(contains_pattern_untrimmed);
	let filters = db::Filters {
		organization_id: query.organization_id.as_deref().filter(|o| !o.is_empty()),
		status: query
			.status
			.as_deref()
			.filter(|s| INBOUND_STATUSES.contains(s)),
		pattern: pattern.as_deref(),
	};
	let (total, rows) = tokio::try_join!(
		db::count(&state.db, &filters),
		db::list(&state.db, &filters, page.limit, page.offset),
	)
	.map_err(ApiError::internal)?;
	let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
	let mut attachments = db::attachments_by_email(&state.db, &ids)
		.await
		.map_err(ApiError::internal)?;
	let items = rows
		.into_iter()
		.map(|row| {
			let files = attachments.remove(&row.id).unwrap_or_default();
			InboundEmailItem::new(row, files)
		})
		.collect();
	Ok(Json(InboundEmailsResponse { items, total }))
}

/// Get a single inbound email with body and headers
///
/// The full received message: bodies, raw source, headers and attachment
/// metadata. Reading a customer's mail is audited
/// (`inbound_email.content_viewed`), and nothing is returned unless the
/// audit row is written. Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/inbound/{emailId}",
	tag = "Admin",
	operation_id = "getApiAdminV1InboundByEmailId",
	params(("emailId" = String, Path)),
	responses(
		(status = 200, body = InboundEmailDetail),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_inbound(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(email_id): Path<String>,
) -> ApiResult<Json<InboundEmailDetail>> {
	let Some(row) = db::find_detail(&state.db, &email_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(ApiError::new(404, "Inbound email not found")
			.why(format!("No inbound email with id {email_id}"))
			.fix("Check the inbound email id and try again"));
	};

	// Reading a customer's received mail is audited, and the audit write
	// must succeed before the content leaves the service.
	AdminAuditEntry::new(
		&ctx.user_id,
		"inbound_email.content_viewed",
		"inbound_email",
	)
	.resource(&row.id)
	.organization(&row.organization_id)
	.write(&state.db)
	.await
	.map_err(ApiError::internal)?;

	let mut attachments = db::attachments_by_email(&state.db, std::slice::from_ref(&row.id))
		.await
		.map_err(ApiError::internal)?;
	let files = attachments.remove(&row.id).unwrap_or_default();
	Ok(Json(InboundEmailDetail::new(row, files)))
}

#[cfg(test)]
mod tests;
