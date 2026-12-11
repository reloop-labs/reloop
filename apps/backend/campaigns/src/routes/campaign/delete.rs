//! `DELETE /v1/{id}`: soft delete a draft or cancelled campaign.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
};

use super::{Call, caller_scope, require_campaign};
use crate::{audit::RequestInfo, db, errors, models::DeleteCampaignResponse, state::AppState};

/// Delete a draft or cancelled campaign
///
/// Deletes a draft or cancelled campaign. Campaigns that are scheduled, sending or sent cannot be deleted; unschedule or cancel them first.
#[utoipa::path(
	delete,
	path = "/v1/{id}",
	tag = "Campaigns",
	operation_id = "deleteApiCampaignsV1ById",
	params(("id" = String, Path, description = "Campaign ID")),
	responses(
		(status = 200, body = DeleteCampaignResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn delete_campaign(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = delete(&state, &ctx, &id).await;
	call.respond_audited("deleted", result)
}

async fn delete(
	state: &AppState,
	ctx: &AuthContext,
	id: &str,
) -> ApiResult<DeleteCampaignResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = caller_scope(state, ctx).await?;
	let row = require_campaign(&state.db, id, organization_id, &scope).await?;
	if !matches!(row.status.as_str(), "draft" | "cancelled") {
		return Err(errors::cannot_delete(&row.id, &row.status));
	}
	// Guarded: never soft-delete a campaign that started sending meanwhile.
	db::soft_delete(&state.db, &row.id, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::state_changed(&row.id))?;
	Ok(DeleteCampaignResponse {
		success: true,
		id: Some(row.id),
	})
}
