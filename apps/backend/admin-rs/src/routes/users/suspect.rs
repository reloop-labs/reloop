//! `PATCH /v1/users/{userId}/suspect`.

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

/// Update user suspect / spam status
///
/// Flags or clears a user as a spam / abuse suspect. With
/// `flagOrganizations`, every organization they belong to is flagged or
/// cleared too. The change and its audit row commit together. Platform
/// admin only.
#[utoipa::path(
	patch,
	path = "/v1/users/{userId}/suspect",
	tag = "Admin",
	operation_id = "patchApiAdminV1UsersByUserIdSuspect",
	params(("userId" = String, Path)),
	request_body = UpdateSuspectBody,
	responses(
		(status = 200, body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_user_suspect(
	AuthAdmin(ctx): AuthAdmin,
	State(pool): State<PgPool>,
	Path(user_id): Path<String>,
	JsonBody(body): JsonBody<UpdateSuspectBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let flag_organizations = body.flag_organizations.unwrap_or(false);
	let now = now_millis();

	let mut tx = pool.begin().await.map_err(ApiError::internal)?;
	let user = db::lock_user(&mut tx, &user_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::user_not_found(&user_id))?;

	db::set_user_suspect(&mut tx, &user_id, &body.columns(None), now)
		.await
		.map_err(ApiError::internal)?;

	let mut affected = 0;
	if flag_organizations {
		let default_reason = format!("Flagged via suspected member ({})", user.email);
		let fields = body.columns(Some(&default_reason));
		affected = db::set_user_organizations_suspect(&mut tx, &user_id, &fields, now)
			.await
			.map_err(ApiError::internal)?;
	}

	let action = if body.is_suspect {
		"user.suspect.flagged"
	} else {
		"user.suspect.cleared"
	};
	AdminAuditEntry::new(&ctx.user_id, action, "user")
		.resource(&user_id)
		.organization_opt(user.active_organization_id)
		.metadata(json!({
			"isSuspect": body.is_suspect,
			"reason": body.reason,
			"severity": body.severity,
			"category": body.category,
			"flagOrganizations": flag_organizations,
			"affectedOrgCount": affected,
		}))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;

	// Elysia's response schema (`successResponse`) stripped the
	// `isSuspect` / `affectedOrgCount` the TS controller returned.
	Ok(Json(SuccessResponse::OK))
}
