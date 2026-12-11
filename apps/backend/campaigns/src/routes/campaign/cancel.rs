//! `POST /v1/{id}/cancel`: stop a scheduled or sending campaign.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiResult,
	auth::{Auth, AuthContext},
};

use super::{Call, caller_scope, campaign_response, cancel_send, reload, require_campaign};
use crate::{audit::RequestInfo, errors, models::CampaignResponse, state::AppState};

/// Cancel a campaign
///
/// Stops a scheduled or sending campaign. Recipients not yet handed to the mail service are skipped; emails already sent are not recalled. A cancelled campaign cannot be restarted; duplicate it to send again.
#[utoipa::path(
	post,
	path = "/v1/{id}/cancel",
	tag = "Campaigns",
	operation_id = "postApiCampaignsV1ByIdCancel",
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
pub async fn cancel_campaign(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = cancel(&state, &ctx, &id).await;
	call.respond_audited("cancelled", result)
}

async fn cancel(state: &AppState, ctx: &AuthContext, id: &str) -> ApiResult<CampaignResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = caller_scope(state, ctx).await?;
	let row = require_campaign(&state.db, id, organization_id, &scope).await?;
	if !matches!(row.status.as_str(), "scheduled" | "sending") {
		return Err(errors::cannot_cancel(&row.id, &row.status));
	}
	// One transaction: flip to cancelled (guarded on status), then skip every
	// recipient not yet handed to mail. Claims need a sending campaign, so
	// no new send starts after this.
	if cancel_send(state, &row.id, organization_id)
		.await?
		.is_none()
	{
		let current = reload(&state.db, &row.id, organization_id).await?;
		return Err(errors::cannot_cancel(&current.id, &current.status));
	}
	let updated = reload(&state.db, &row.id, organization_id).await?;
	campaign_response(&state.db, &updated, organization_id).await
}
