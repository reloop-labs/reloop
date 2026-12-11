//! `POST /v1/{id}/resume`: restart a stalled send.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiResult,
	auth::{Auth, AuthContext},
};

use super::{
	Call, api_key_id, assert_verified_from_domain, caller_scope, campaign_response, reload,
	require_campaign, resume_send,
};
use crate::{
	audit::RequestInfo, errors, models::CampaignResponse, scope::ScopeExt, state::AppState,
};

/// Resume a sending campaign
///
/// Restarts delivery for a campaign that is sending but has stalled, for example after it ran out of credits or hit the daily limit. Only recipients that have not been sent yet are delivered, so nobody receives the campaign twice. Does nothing if a send is already queued.
#[utoipa::path(
	post,
	path = "/v1/{id}/resume",
	tag = "Campaigns",
	operation_id = "postApiCampaignsV1ByIdResume",
	params(("id" = String, Path, description = "Campaign ID")),
	responses(
		(status = 200, body = CampaignResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
		(status = 503, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn resume_campaign(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = resume(&state, &ctx, &id).await;
	call.respond_audited("resumed", result)
}

async fn resume(state: &AppState, ctx: &AuthContext, id: &str) -> ApiResult<CampaignResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = caller_scope(state, ctx).await?;
	let row = require_campaign(&state.db, id, organization_id, &scope).await?;
	if row.status != "sending" {
		return Err(errors::cannot_resume(&row.id, &row.status));
	}
	scope.require_from(&row.from_email)?;
	assert_verified_from_domain(&state.db, organization_id, &row.from_email).await?;
	resume_send(state, &row.id, organization_id, api_key_id(ctx)).await?;
	let fresh = reload(&state.db, &row.id, organization_id).await?;
	campaign_response(&state.db, &fresh, organization_id).await
}
