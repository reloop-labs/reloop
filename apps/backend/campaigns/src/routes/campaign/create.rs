//! `POST /v1/create`: a draft, scheduled or immediately sending campaign.

use axum::{body::Bytes, extract::State, response::Response};
use reloop_service::{ApiError, ApiResult, auth::Auth, auth::AuthContext};
use serde_json::Value;

use super::{
	Call, api_key_id, assert_template_in_org, assert_verified_from_domain, caller_scope,
	campaign_response, future_time, preview_audience, reload, schedule_start, start_now,
};
use crate::{
	audit::RequestInfo,
	db::{self, NewCampaign},
	engine::audience::normalize_csv_emails,
	errors,
	models::{AudienceType, CampaignResponse, CreateCampaignBody},
	scope::ScopeExt,
	state::AppState,
	validate,
};

/// Create a campaign
///
/// Creates a draft broadcast campaign. Pass sendImmediately or scheduledAt to start delivery.
#[utoipa::path(
	post,
	path = "/v1/create",
	tag = "Campaigns",
	operation_id = "postApiCampaignsV1Create",
	request_body = CreateCampaignBody,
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
pub async fn create_campaign(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let input = validate::create_body(body.as_ref())?;
		create(&state, &ctx, input).await
	}
	.await;
	call.respond_audited("created", result)
}

async fn create(
	state: &AppState,
	ctx: &AuthContext,
	body: CreateCampaignBody,
) -> ApiResult<CampaignResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let send_immediately = body.send_immediately.unwrap_or(false);
	let name = body.name.trim();
	if name.is_empty() {
		return Err(errors::name_required());
	}
	// Subject and from may be empty on drafts; enforced at send/schedule.
	let subject = body.subject.as_deref().map_or("", str::trim);
	let from_name = body.from_name.as_deref().map_or("", str::trim);
	let from_email = body.from_email.as_deref().map_or("", str::trim);
	let requested_schedule = body.scheduled_at.as_deref().filter(|s| !s.is_empty());

	// A restricted key may only create campaigns it is allowed to send, even
	// as drafts, since it can only see campaigns inside its scope.
	caller_scope(state, ctx).await?.require_from(from_email)?;
	assert_template_in_org(&state.db, body.template_id.as_deref(), organization_id).await?;
	if send_immediately || requested_schedule.is_some() {
		if subject.is_empty() {
			return Err(errors::subject_required());
		}
		assert_verified_from_domain(&state.db, organization_id, from_email).await?;
	}

	let csv_emails = normalize_csv_emails(
		body.csv_emails
			.as_deref()
			.unwrap_or_default()
			.iter()
			.map(String::as_str),
	);
	if body.audience_type == AudienceType::Csv && csv_emails.is_empty() {
		return Err(errors::invalid_audience(
			"CSV audience has no valid emails.",
		));
	}
	let target_id = body
		.audience_target_id
		.as_deref()
		.filter(|id| !id.is_empty());
	if matches!(
		body.audience_type,
		AudienceType::Group | AudienceType::Channel
	) && target_id.is_none()
	{
		return Err(errors::invalid_audience(format!(
			"A {} id is required.",
			body.audience_type.as_str()
		)));
	}

	let scheduled_at = match requested_schedule {
		Some(raw) if !send_immediately => Some(future_time(validate::parse_js_date(raw))?),
		_ => None,
	};

	// A scheduled campaign is stored as a draft until its audience checks
	// out, so a 400 never leaves behind a campaign the engine would send.
	let status = if send_immediately { "sending" } else { "draft" };
	let created = db::insert_campaign(
		&state.db,
		NewCampaign {
			organization_id,
			user_id: &ctx.user_id,
			name,
			subject,
			preview_text: body
				.preview_text
				.as_deref()
				.map(str::trim)
				.filter(|p| !p.is_empty()),
			from_name,
			from_email,
			reply_to: body
				.reply_to
				.as_deref()
				.map(str::trim)
				.filter(|r| !r.is_empty()),
			status,
			audience_type: body.audience_type.as_str(),
			audience_target_id: target_id,
			audience_target_name: body
				.audience_target_name
				.as_deref()
				.filter(|n| !n.is_empty()),
			csv_emails: Value::from(csv_emails),
			template_id: body.template_id.as_deref().filter(|id| !id.is_empty()),
			content: Value::Array(body.content.unwrap_or_default()),
			content_html: body.content_html.as_deref().unwrap_or_default(),
			scheduled_at: None,
		},
	)
	.await
	.map_err(ApiError::internal)?;

	let key = api_key_id(ctx);
	if send_immediately {
		if let Err(error) = start_now(state, &created.id, organization_id, key).await {
			// Nothing was queued: leave a draft the caller can send again.
			if let Err(e) =
				db::revert_launch(&state.db, &created.id, organization_id, "draft").await
			{
				tracing::error!(error = %e, campaign_id = %created.id, "Could not revert campaign launch");
			}
			return Err(error);
		}
	} else if let Some(at) = scheduled_at {
		let scheduled = async {
			preview_audience(state, &created.id, organization_id).await?;
			db::set_scheduled(&state.db, &created.id, organization_id, db::to_millis(at))
				.await
				.map_err(ApiError::internal)?
				.ok_or_else(|| errors::state_changed(&created.id))?;
			schedule_start(state, &created.id, organization_id, at, key).await
		}
		.await;
		if let Err(error) = scheduled {
			// Nothing was scheduled: don't leave a half-made campaign behind.
			if let Err(e) = db::discard_unsent(&state.db, &created.id, organization_id).await {
				tracing::error!(error = %e, campaign_id = %created.id, "Could not discard campaign");
			}
			return Err(error);
		}
	}

	let fresh = reload(&state.db, &created.id, organization_id).await?;
	campaign_response(&state.db, &fresh, organization_id).await
}
