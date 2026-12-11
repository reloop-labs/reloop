//! `POST /v1/{id}/duplicate`: a new draft with the same content.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
};
use serde_json::Value;

use super::{Call, caller_scope, campaign_response, require_campaign};
use crate::{
	audit::RequestInfo,
	db::{self, NewCampaign},
	models::CampaignResponse,
	state::AppState,
};

/// `name` is `varchar(255)`, counted in characters.
const NAME_MAX_CHARS: usize = 255;
const COPY_SUFFIX: &str = " (Copy)";

/// `"<name> (Copy)"`, shortening the original so it fits the column (the TS
/// service failed with a 500 for names near the limit).
pub fn copy_name(name: &str) -> String {
	let room = NAME_MAX_CHARS - COPY_SUFFIX.chars().count();
	let base: String = name.chars().take(room).collect();
	format!("{base}{COPY_SUFFIX}")
}

/// Duplicate a campaign
///
/// Creates a new draft with the same content, sender and audience as an existing campaign, in any status. Use it to resend or adapt a campaign that has already been sent or cancelled.
#[utoipa::path(
	post,
	path = "/v1/{id}/duplicate",
	tag = "Campaigns",
	operation_id = "postApiCampaignsV1ByIdDuplicate",
	params(("id" = String, Path, description = "Campaign ID")),
	responses(
		(status = 200, body = CampaignResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn duplicate_campaign(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = duplicate(&state, &ctx, &id).await;
	call.respond_audited("duplicated", result)
}

async fn duplicate(state: &AppState, ctx: &AuthContext, id: &str) -> ApiResult<CampaignResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = caller_scope(state, ctx).await?;
	let row = require_campaign(&state.db, id, organization_id, &scope).await?;
	let name = copy_name(&row.name);
	let csv_emails = if row.csv_emails.is_array() {
		row.csv_emails.clone()
	} else {
		Value::Array(Vec::new())
	};
	let content = if row.content.is_array() {
		row.content.clone()
	} else {
		Value::Array(Vec::new())
	};
	let created = db::insert_campaign(
		&state.db,
		NewCampaign {
			organization_id,
			user_id: &ctx.user_id,
			name: &name,
			subject: &row.subject,
			preview_text: row.preview_text.as_deref(),
			from_name: &row.from_name,
			from_email: &row.from_email,
			reply_to: row.reply_to.as_deref(),
			status: "draft",
			audience_type: &row.audience_type,
			audience_target_id: row.audience_target_id.as_deref(),
			audience_target_name: row.audience_target_name.as_deref(),
			csv_emails,
			template_id: row.template_id.as_deref(),
			content,
			content_html: &row.content_html,
			scheduled_at: None,
		},
	)
	.await
	.map_err(ApiError::internal)?;
	campaign_response(&state.db, &created, organization_id).await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn copy_names_fit_the_column() {
		assert_eq!(copy_name("Launch"), "Launch (Copy)");
		let long = "é".repeat(255);
		let copy = copy_name(&long);
		assert_eq!(copy.chars().count(), 255);
		assert!(copy.ends_with(" (Copy)"));
	}
}
