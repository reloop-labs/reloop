//! `POST /v1/{id}/test`: send the campaign to one address.

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiResult,
	auth::{Auth, AuthContext},
};

use super::{Call, api_key_id, assert_verified_from_domain, caller_scope, require_campaign};
use crate::{
	audit::RequestInfo,
	engine::{self, TestSend},
	errors,
	models::{SuccessResponse, TestSendBody},
	scope::ScopeExt,
	state::AppState,
	validate,
};

/// Send a test email for a campaign
///
/// Sends the campaign once to the given address, with merge variables filled from `variables` (by default the recipient is greeted as "there"). Test sends are tagged `test` and do not count toward the campaign's stats.
#[utoipa::path(
	post,
	path = "/v1/{id}/test",
	tag = "Campaigns",
	operation_id = "postApiCampaignsV1ByIdTest",
	params(("id" = String, Path, description = "Campaign ID")),
	request_body = TestSendBody,
	responses(
		(status = 200, body = SuccessResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn test_campaign(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let input = validate::test_body(body.as_ref())?;
		test_send(&state, &ctx, &id, input).await
	}
	.await;
	call.respond_audited("test_sent", result)
}

async fn test_send(
	state: &AppState,
	ctx: &AuthContext,
	id: &str,
	body: TestSendBody,
) -> ApiResult<SuccessResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = caller_scope(state, ctx).await?;
	let row = require_campaign(&state.db, id, organization_id, &scope).await?;
	scope.require_from(&row.from_email)?;
	if !body.to.contains('@') {
		return Err(errors::test_failed("A valid recipient email is required."));
	}
	assert_verified_from_domain(&state.db, organization_id, &row.from_email).await?;
	engine::send_test(
		state,
		&TestSend {
			organization_id,
			user_id: &row.user_id,
			campaign_id: &row.id,
			subject: &row.subject,
			from_name: &row.from_name,
			from_email: &row.from_email,
			reply_to: row.reply_to.as_deref(),
			content_html: &row.content_html,
			to: &body.to,
			variables: body.variables.as_ref(),
			// Mail enforces this key's scope on the test send too.
			api_key_id: api_key_id(ctx),
		},
	)
	.await
	.map_err(|error| errors::test_failed(error.message()))?;
	Ok(SuccessResponse { success: true })
}
