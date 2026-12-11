//! `GET /v1/{id}`.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::auth::Auth;

use super::{Call, caller_scope, campaign_response, require_campaign};
use crate::{audit::RequestInfo, models::CampaignResponse, state::AppState};

/// Get a campaign
///
/// Returns a campaign with its content, audience, status and delivery counts.
#[utoipa::path(
	get,
	path = "/v1/{id}",
	tag = "Campaigns",
	operation_id = "getApiCampaignsV1ById",
	params(("id" = String, Path, description = "Campaign ID")),
	responses(
		(status = 200, body = CampaignResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_campaign(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let organization_id = call.organization_id();
	let result = async {
		let scope = caller_scope(&state, &ctx).await?;
		let row = require_campaign(&state.db, &id, organization_id, &scope).await?;
		campaign_response(&state.db, &row, organization_id).await
	}
	.await;
	call.respond(result)
}
