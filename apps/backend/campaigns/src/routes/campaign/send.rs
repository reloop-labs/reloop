//! `POST /v1/{id}/send`: send a draft or scheduled campaign now.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
};

use super::{
	Call, api_key_id, assert_verified_from_domain, caller_scope, campaign_response, reload,
	require_campaign, start_now,
};
use crate::{
	audit::RequestInfo, db, errors, models::CampaignResponse, scope::ScopeExt, state::AppState,
};

/// Send a campaign now
///
/// Starts delivering a draft or scheduled campaign right away. The audience is frozen when the send starts; unsubscribed and suppressed contacts are skipped.
#[utoipa::path(
	post,
	path = "/v1/{id}/send",
	tag = "Campaigns",
	operation_id = "postApiCampaignsV1ByIdSend",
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
pub async fn send_campaign(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = send(&state, &ctx, &id).await;
	call.respond_audited("sent", result)
}

async fn send(state: &AppState, ctx: &AuthContext, id: &str) -> ApiResult<CampaignResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = caller_scope(state, ctx).await?;
	let row = require_campaign(&state.db, id, organization_id, &scope).await?;
	if !matches!(row.status.as_str(), "draft" | "scheduled") {
		return Err(errors::cannot_send(&row.id, &row.status));
	}
	if row.subject.trim().is_empty() {
		return Err(errors::subject_required());
	}
	scope.require_from(&row.from_email)?;
	assert_verified_from_domain(&state.db, organization_id, &row.from_email).await?;
	// Claim the launch first (guarded on status) so two concurrent sends, or
	// a send racing unschedule/cancel, can't both launch it.
	let launched = db::claim_launch(&state.db, &row.id, organization_id)
		.await
		.map_err(ApiError::internal)?;
	if launched.is_none() {
		let current = reload(&state.db, &row.id, organization_id).await?;
		return Err(errors::cannot_send(&current.id, &current.status));
	}
	if let Err(error) = start_now(state, &row.id, organization_id, api_key_id(ctx)).await {
		// Nothing was queued: put the campaign back so it can be sent again.
		if let Err(e) = db::revert_launch(&state.db, &row.id, organization_id, &row.status).await {
			tracing::error!(error = %e, campaign_id = %row.id, "Could not revert campaign launch");
		}
		return Err(error);
	}
	let fresh = reload(&state.db, &row.id, organization_id).await?;
	campaign_response(&state.db, &fresh, organization_id).await
}
