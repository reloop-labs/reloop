//! `PATCH /v1/organizations/{organizationId}/suspect`.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use serde_json::json;
use sqlx::PgPool;

use super::db;
use crate::{
	audit::{AdminAuditEntry, now_millis},
	errors,
	extract::JsonBody,
	models::{SuccessResponse, UpdateSuspectBody},
};

/// Update organization suspect / spam status
///
/// Flags or clears an organization as a spam / abuse suspect. With
/// `flagUsers`, every member is flagged or cleared too. The change and its
/// audit row commit together. Platform admin only.
#[utoipa::path(
	patch,
	path = "/v1/organizations/{organizationId}/suspect",
	tag = "Admin",
	operation_id = "patchApiAdminV1OrganizationsByOrganizationIdSuspect",
	params(("organizationId" = String, Path)),
	request_body = UpdateSuspectBody,
	responses(
		(status = 200, body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_organization_suspect(
	AuthAdmin(ctx): AuthAdmin,
	State(pool): State<PgPool>,
	Path(organization_id): Path<String>,
	JsonBody(body): JsonBody<UpdateSuspectBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let flag_users = body.flag_users.unwrap_or(false);
	let now = now_millis();

	let mut tx = pool.begin().await.map_err(ApiError::internal)?;
	let org = db::lock_organization(&mut tx, &organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::organization_not_found(&organization_id))?;

	db::set_organization_suspect(&mut tx, &organization_id, &body.columns(None), now)
		.await
		.map_err(ApiError::internal)?;

	let mut affected = 0;
	if flag_users {
		let default_reason = format!("Flagged via suspected organization ({})", org.name);
		let fields = body.columns(Some(&default_reason));
		affected = db::set_members_suspect(&mut tx, &organization_id, &fields, now)
			.await
			.map_err(ApiError::internal)?;
	}

	let action = if body.is_suspect {
		"organization.suspect.flagged"
	} else {
		"organization.suspect.cleared"
	};
	AdminAuditEntry::new(&ctx.user_id, action, "organization")
		.resource(&organization_id)
		.organization(&organization_id)
		.metadata(json!({
			"isSuspect": body.is_suspect,
			"reason": body.reason,
			"severity": body.severity,
			"category": body.category,
			"flagUsers": flag_users,
			"affectedUserCount": affected,
		}))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;

	// Elysia's response schema (`successResponse`) stripped the
	// `isSuspect` / `affectedUserCount` the TS controller returned.
	Ok(Json(SuccessResponse::OK))
}
