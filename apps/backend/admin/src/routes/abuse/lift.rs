//! `POST /v1/abuse/organizations/{organizationId}/lift`.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};

use super::{
	check_length, errors,
	models::LiftBody,
	service::{self, LiftOutcome, now_utc},
};
use crate::{errors as shared_errors, extract::JsonBody, models::SuccessResponse, state::AppState};

/// Lift an organization's abuse restriction
///
/// Reactivates a restricted (or suspended) organization: sending resumes,
/// the restriction and suspect flag are cleared and its open abuse events
/// are dismissed (actioned ones stay actioned). Member bans and reputation
/// pauses are untouched. The change and its `organization.abuse.lifted`
/// audit row commit together. Platform admin only.
#[utoipa::path(
	post,
	path = "/v1/abuse/organizations/{organizationId}/lift",
	tag = "Admin",
	operation_id = "postApiAdminV1AbuseOrganizationsByOrganizationIdLift",
	params(("organizationId" = String, Path)),
	request_body = LiftBody,
	responses(
		(status = 200, body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn lift_restriction(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(organization_id): Path<String>,
	JsonBody(body): JsonBody<LiftBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let reason = body.reason.trim();
	let mut problems = Vec::new();
	check_length(&mut problems, "/reason", reason, 1, 500);
	if !problems.is_empty() {
		return Err(ApiError::validation("request body", problems));
	}
	let now = now_utc();
	match service::lift(&state.db, &organization_id, &ctx.user_id, reason, now)
		.await
		.map_err(ApiError::internal)?
	{
		LiftOutcome::Lifted => {
			service::publish_unrestricted(&state.bus, &organization_id, now).await;
			Ok(Json(SuccessResponse::OK))
		}
		LiftOutcome::NotFound => Err(shared_errors::organization_not_found(&organization_id)),
		LiftOutcome::NotRestricted => Err(errors::not_restricted(&organization_id)),
	}
}
