//! suppressions routes, ported from `apps/backend/admin/src/routes/admin/`
//! `suppressions/suppressions.route.ts`, `suppressions/suppressions.controllers.ts`.

mod db;
mod models;

use axum::{
	Json, Router,
	extract::{Path, State},
	routing::{get, post},
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use serde_json::json;
use utoipa::OpenApi;

use self::models::{ListQuery, RemoveSuppressionResponse, SuppressionsResponse};
use crate::{
	audit::{AdminAuditEntry, now_millis},
	extract::{QueryParams, contains_pattern, default_page},
	state::AppState,
};

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(list_suppressions, remove_suppression))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/suppressions", get(list_suppressions))
		.route(
			"/v1/suppressions/{contactId}/remove",
			post(remove_suppression),
		)
}

fn contact_not_found(contact_id: &str) -> ApiError {
	ApiError::new(404, "Contact not found")
		.why(format!("No contact with id {contact_id}"))
		.fix("Refresh the suppression list and try again")
}

/// List suppressed contacts across all organizations
///
/// Contacts the send-time check refuses: blocked, or carrying a bounce,
/// complaint or full-mailbox reason (deleted contacts included, since they
/// still block the address). Newest suppression first. Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/suppressions",
	tag = "Admin",
	operation_id = "getApiAdminV1Suppressions",
	params(ListQuery),
	responses(
		(status = 200, body = SuppressionsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_suppressions(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	QueryParams(query): QueryParams<ListQuery>,
) -> ApiResult<Json<SuppressionsResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let pattern = query
		.q
		.as_deref()
		.filter(|q| !q.is_empty())
		.map(contains_pattern);
	let (total, items) = tokio::try_join!(
		db::count(&state.db, query.reason, pattern.as_deref()),
		db::list(
			&state.db,
			query.reason,
			pattern.as_deref(),
			page.limit,
			page.offset
		),
	)
	.map_err(ApiError::internal)?;
	Ok(Json(SuppressionsResponse { items, total }))
}

/// Remove a suppression for the contact's organization only
///
/// Clears the selected contact's suppression, and any other suppressed row for the same address in the same organization. Other organizations' bounces, complaints and unsubscribes are left untouched. The change and its audit entry commit together.
#[utoipa::path(
	post,
	path = "/v1/suppressions/{contactId}/remove",
	tag = "Admin",
	operation_id = "postApiAdminV1SuppressionsByContactIdRemove",
	params(("contactId" = String, Path)),
	responses(
		(status = 200, body = RemoveSuppressionResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn remove_suppression(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(contact_id): Path<String>,
) -> ApiResult<Json<RemoveSuppressionResponse>> {
	let existing = db::find_contact(&state.db, &contact_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| contact_not_found(&contact_id))?;
	let email = existing.email.to_lowercase();

	// Same transaction: if the audit row cannot be written, the removal
	// rolls back.
	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let cleared = db::clear_suppressions(
		&mut tx,
		&existing.organization_id,
		&contact_id,
		&email,
		now_millis(),
	)
	.await
	.map_err(ApiError::internal)?;
	AdminAuditEntry::new(&ctx.user_id, "suppression.removed", "contact")
		.resource(&contact_id)
		.organization(&existing.organization_id)
		.metadata(json!({
			"email": email,
			"previousStatus": existing.status,
			"previousReason": existing.suppression_reason,
			"clearedContactIds": cleared,
		}))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;

	Ok(Json(RemoveSuppressionResponse {
		success: true,
		cleared: cleared.len(),
	}))
}

#[cfg(test)]
mod tests;
