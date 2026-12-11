//! `PATCH /v1/{id}`: edit a draft or scheduled campaign.

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
};
use serde_json::Value;

use super::{
	Call, api_key_id, assert_template_in_org, assert_verified_from_domain, caller_scope,
	campaign_response, require_campaign, schedule_start,
};
use crate::{
	audit::RequestInfo,
	db::{self, CampaignPatch},
	engine::audience::normalize_csv_emails,
	errors,
	models::{CampaignResponse, UpdateCampaignBody},
	scope::ScopeExt,
	state::AppState,
	validate,
};

/// Update a draft campaign
///
/// Changes the content, sender or audience of a draft or scheduled campaign. Only the fields sent are changed. A campaign that started sending can no longer be edited; duplicate it instead.
#[utoipa::path(
	patch,
	path = "/v1/{id}",
	tag = "Campaigns",
	operation_id = "patchApiCampaignsV1ById",
	params(("id" = String, Path, description = "Campaign ID")),
	request_body = UpdateCampaignBody,
	responses(
		(status = 200, body = CampaignResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn update_campaign(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let input = validate::update_body(body.as_ref())?;
		update(&state, &ctx, &id, input).await
	}
	.await;
	call.respond_audited("updated", result)
}

/// `"x" || null`: empty strings clear the column.
fn or_null(value: Option<String>) -> Option<Option<String>> {
	value.map(|v| Some(v).filter(|v| !v.is_empty()))
}

/// Trimmed, empty clears the column.
fn trimmed_or_null(value: Option<String>) -> Option<Option<String>> {
	or_null(value.map(|v| v.trim().to_string()))
}

fn trimmed(value: Option<String>) -> Option<String> {
	value.map(|v| v.trim().to_string())
}

pub fn patch(body: UpdateCampaignBody) -> CampaignPatch {
	CampaignPatch {
		name: trimmed(body.name),
		subject: trimmed(body.subject),
		preview_text: trimmed_or_null(body.preview_text),
		from_name: trimmed(body.from_name),
		from_email: trimmed(body.from_email),
		reply_to: trimmed_or_null(body.reply_to),
		audience_type: body.audience_type.map(|t| t.as_str()),
		audience_target_id: or_null(body.audience_target_id),
		audience_target_name: or_null(body.audience_target_name),
		template_id: or_null(body.template_id),
		content: body.content.map(Value::Array),
		content_html: body.content_html,
		csv_emails: body
			.csv_emails
			.map(|emails| Value::from(normalize_csv_emails(emails.iter().map(String::as_str)))),
	}
}

async fn update(
	state: &AppState,
	ctx: &AuthContext,
	id: &str,
	body: UpdateCampaignBody,
) -> ApiResult<CampaignResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = caller_scope(state, ctx).await?;
	let row = require_campaign(&state.db, id, organization_id, &scope).await?;
	if !matches!(row.status.as_str(), "draft" | "scheduled") {
		return Err(errors::not_draft(&row.id));
	}
	if let Some(from_email) = body.from_email.as_deref() {
		scope.require_from(from_email)?;
		if !from_email.is_empty() {
			assert_verified_from_domain(&state.db, organization_id, from_email).await?;
		}
	}
	assert_template_in_org(&state.db, body.template_id.as_deref(), organization_id).await?;

	// Guarded: the engine may have started sending since we read the row.
	let updated = db::update_campaign(&state.db, &row.id, organization_id, patch(body))
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::not_draft(&row.id))?;

	// The last editor of a scheduled campaign becomes its launcher, so the
	// start carries their API key (or none for a dashboard edit) and matches
	// the from address they just approved.
	if updated.status == "scheduled"
		&& let Some(at) = updated.scheduled_at
	{
		schedule_start(
			state,
			&updated.id,
			organization_id,
			at.and_utc(),
			api_key_id(ctx),
		)
		.await?;
	}
	campaign_response(&state.db, &updated, organization_id).await
}
