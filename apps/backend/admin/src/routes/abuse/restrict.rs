//! `POST /v1/abuse/organizations/{organizationId}/restrict`.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};

use super::{
	check_length, errors,
	models::{RestrictBody, RestrictResponse},
	service::{self, RestrictOutcome, now_utc},
};
use crate::{errors as shared_errors, extract::JsonBody, state::AppState};

/// Restrict an organization for phishing or scams
///
/// Pauses all sending (the organization is suspended, so every API, SMTP,
/// campaign and automation send is refused), flags it as a phishing
/// suspect, marks its open abuse events actioned and emails its owners and
/// admins `message`, which their dashboard also shows. `reason` is internal.
/// The change and its `organization.abuse.restricted` audit row commit
/// together. Platform admin only.
#[utoipa::path(
	post,
	path = "/v1/abuse/organizations/{organizationId}/restrict",
	tag = "Admin",
	operation_id = "postApiAdminV1AbuseOrganizationsByOrganizationIdRestrict",
	params(("organizationId" = String, Path)),
	request_body = RestrictBody,
	responses(
		(status = 200, body = RestrictResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn restrict_organization(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(organization_id): Path<String>,
	JsonBody(body): JsonBody<RestrictBody>,
) -> ApiResult<Json<RestrictResponse>> {
	let message = body.message.trim();
	let reason = body.reason.trim();
	let mut problems = Vec::new();
	check_length(&mut problems, "/message", message, 1, 1000);
	check_length(&mut problems, "/reason", reason, 1, 500);
	if !problems.is_empty() {
		return Err(ApiError::validation("request body", problems));
	}
	let now = now_utc();
	match service::restrict_by_admin(
		&state.db,
		&organization_id,
		&ctx.user_id,
		reason,
		message,
		now,
	)
	.await
	.map_err(ApiError::internal)?
	{
		RestrictOutcome::Restricted { restricted_at } => {
			service::publish_restricted(&state.bus, &organization_id, message, "admin", &[], now)
				.await;
			Ok(Json(RestrictResponse {
				success: true,
				restricted_at,
			}))
		}
		RestrictOutcome::NotFound => Err(shared_errors::organization_not_found(&organization_id)),
		RestrictOutcome::AlreadyRestricted => Err(errors::already_restricted(&organization_id)),
		RestrictOutcome::Deleted => Err(errors::organization_deleted(&organization_id)),
	}
}
