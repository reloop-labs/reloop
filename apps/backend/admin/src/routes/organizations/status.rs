//! `PATCH /v1/organizations/{organizationId}/status`.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin, bus::Bus};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
	db,
	models::{OrganizationStatus, UpdateOrgStatusBody},
};
use crate::{
	audit::{AdminAuditEntry, now_millis},
	errors,
	extract::JsonBody,
	models::SuccessResponse,
	routes::abuse::service as abuse,
};

/// The audit metadata as TS wrote it: `reason` only when given (JSON
/// dropped the `undefined`).
fn status_metadata(previous_status: &impl serde::Serialize, reason: Option<&str>) -> Value {
	let mut metadata = json!({ "previousStatus": previous_status });
	if let Some(reason) = reason {
		metadata["reason"] = json!(reason);
	}
	metadata
}

/// Update organization status
///
/// Sets an organization `active`, `suspended` or `deleted`. The change and
/// its `organization.<status>` audit row commit together. Reactivating also
/// ends an abuse restriction: its open abuse events are dismissed and
/// `organization.unrestricted` is published. Platform admin only.
#[utoipa::path(
	patch,
	path = "/v1/organizations/{organizationId}/status",
	tag = "Admin",
	operation_id = "patchApiAdminV1OrganizationsByOrganizationIdStatus",
	params(("organizationId" = String, Path)),
	request_body = UpdateOrgStatusBody,
	responses(
		(status = 200, body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_organization_status(
	AuthAdmin(ctx): AuthAdmin,
	State(pool): State<PgPool>,
	State(bus): State<Bus>,
	Path(organization_id): Path<String>,
	JsonBody(body): JsonBody<UpdateOrgStatusBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let unrestricted = set_organization_status(
		&pool,
		&ctx.user_id,
		&organization_id,
		body.status,
		body.reason,
	)
	.await?;
	if unrestricted {
		abuse::publish_unrestricted(&bus, &organization_id, abuse::now_utc()).await;
	}
	Ok(Json(SuccessResponse::OK))
}

/// `updateOrganizationStatusController`. The row is locked while it
/// changes, so `previousStatus` in the audit row is exact. Returns whether
/// an abuse restriction ended (publish `organization.unrestricted`).
pub async fn set_organization_status(
	pool: &PgPool,
	actor_user_id: &str,
	organization_id: &str,
	status: OrganizationStatus,
	reason: Option<String>,
) -> ApiResult<bool> {
	let mut tx = pool.begin().await.map_err(ApiError::internal)?;
	let org = db::lock_organization(&mut tx, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::organization_not_found(organization_id))?;
	let unrestricted = if status == OrganizationStatus::Active {
		abuse::end_restriction(
			&mut tx,
			organization_id,
			actor_user_id,
			reason.as_deref(),
			abuse::now_utc(),
		)
		.await
		.map_err(ApiError::internal)?
		.was_restricted
	} else {
		false
	};
	db::set_status(&mut tx, organization_id, status, now_millis())
		.await
		.map_err(ApiError::internal)?;
	AdminAuditEntry::new(
		actor_user_id,
		format!("organization.{}", status.as_str()),
		"organization",
	)
	.resource(organization_id)
	.organization(organization_id)
	.metadata(status_metadata(&org.status, reason.as_deref()))
	.write(&mut *tx)
	.await
	.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	Ok(unrestricted)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reason_is_omitted_when_not_given() {
		assert_eq!(
			status_metadata(&"active", None),
			json!({ "previousStatus": "active" })
		);
		assert_eq!(
			status_metadata(&"active", Some("spam")),
			json!({ "previousStatus": "active", "reason": "spam" })
		);
	}
}
