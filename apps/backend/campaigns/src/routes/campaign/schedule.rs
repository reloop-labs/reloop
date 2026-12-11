//! `POST /v1/{id}/schedule`.

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use chrono::{DateTime, Utc};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
};

use super::{
	Call, api_key_id, assert_verified_from_domain, caller_scope, campaign_response, future_time,
	preview_audience, reload, require_campaign, schedule_start,
};
use crate::{
	audit::RequestInfo,
	db, errors,
	models::{CampaignResponse, ScheduleBody},
	scope::ScopeExt,
	state::AppState,
	validate,
};

/// Schedule a campaign
///
/// Schedules a draft (or reschedules a scheduled) campaign to start sending at scheduledAt. The audience is checked now but frozen only when the send starts, so contacts who join or unsubscribe before then are respected.
#[utoipa::path(
	post,
	path = "/v1/{id}/schedule",
	tag = "Campaigns",
	operation_id = "postApiCampaignsV1ByIdSchedule",
	params(("id" = String, Path, description = "Campaign ID")),
	request_body = ScheduleBody,
	responses(
		(status = 200, body = CampaignResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
		(status = 503, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn schedule_campaign(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let at = validate::schedule_body(body.as_ref())?;
		schedule(&state, &ctx, &id, at).await
	}
	.await;
	call.respond_audited("scheduled", result)
}

async fn schedule(
	state: &AppState,
	ctx: &AuthContext,
	id: &str,
	at: DateTime<Utc>,
) -> ApiResult<CampaignResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = caller_scope(state, ctx).await?;
	let row = require_campaign(&state.db, id, organization_id, &scope).await?;
	if !matches!(row.status.as_str(), "draft" | "scheduled") {
		return Err(errors::cannot_schedule(&row.id, &row.status));
	}
	let at = future_time(Some(at))?;
	if row.subject.trim().is_empty() {
		return Err(errors::subject_required());
	}
	scope.require_from(&row.from_email)?;
	assert_verified_from_domain(&state.db, organization_id, &row.from_email).await?;
	preview_audience(state, &row.id, organization_id).await?;
	// Guarded: a start racing this call may already have moved the campaign
	// to `sending`; flipping it back would strand it mid-send.
	let Some(updated) = db::set_scheduled(&state.db, &row.id, organization_id, db::to_millis(at))
		.await
		.map_err(ApiError::internal)?
	else {
		let current = reload(&state.db, &row.id, organization_id).await?;
		return Err(errors::cannot_schedule(&current.id, &current.status));
	};
	schedule_start(state, &row.id, organization_id, at, api_key_id(ctx)).await?;
	campaign_response(&state.db, &updated, organization_id).await
}
