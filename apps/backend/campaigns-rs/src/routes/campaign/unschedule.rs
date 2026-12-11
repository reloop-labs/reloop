//! `POST /v1/{id}/unschedule`: back to draft.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
};

use super::{Call, caller_scope, campaign_response, cancel_start, reload, require_campaign};
use crate::{audit::RequestInfo, db, errors, models::CampaignResponse, state::AppState};

/// Unschedule a campaign
///
/// Moves a scheduled campaign back to draft and removes its pending send, keeping all content. Schedule it again or send it later. To stop a campaign that is already sending, use cancel.
#[utoipa::path(
	post,
	path = "/v1/{id}/unschedule",
	tag = "Campaigns",
	operation_id = "postApiCampaignsV1ByIdUnschedule",
	params(("id" = String, Path, description = "Campaign ID")),
	responses(
		(status = 200, body = CampaignResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn unschedule_campaign(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = unschedule(&state, &ctx, &id).await;
	call.respond_audited("unscheduled", result)
}

async fn unschedule(state: &AppState, ctx: &AuthContext, id: &str) -> ApiResult<CampaignResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = caller_scope(state, ctx).await?;
	let row = require_campaign(&state.db, id, organization_id, &scope).await?;
	if row.status != "scheduled" {
		return Err(errors::not_scheduled(&row.id, &row.status));
	}
	// Guarded on status: the start may have fired between read and write.
	let Some(updated) = db::unschedule(&state.db, &row.id, organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		let current = reload(&state.db, &row.id, organization_id).await?;
		return Err(errors::not_scheduled(&current.id, &current.status));
	};
	// The campaign is a draft now, which the engine never starts; a failure
	// to drop the pending start is only logged.
	let _ = cancel_start(state, &row.id, organization_id).await;
	campaign_response(&state.db, &updated, organization_id).await
}
