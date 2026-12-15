//! `POST /v1/drafts/` (routes/drafts/drafts.routes.ts).

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{
	controllers,
	models::{DraftBody, DraftItem},
};
use crate::{
	extract::{JsonBody, field_error},
	scope,
	state::AppState,
};

/// Create Draft
///
/// Create Draft
#[utoipa::path(
	post,
	path = "/v1/drafts/",
	tag = "Drafts",
	operation_id = "postApiInboxV1Drafts",
	request_body = DraftBody,
	responses(
		(status = 200, body = DraftItem),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn create_draft(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	JsonBody(mut body): JsonBody<DraftBody>,
) -> ApiResult<Json<DraftItem>> {
	// `mailboxId: t.String()` is required on create.
	let Some(mailbox_id) = body.mailbox_id.take() else {
		return Err(ApiError::validation(
			"body",
			vec![field_error("/mailboxId", "Expected required property")],
		));
	};
	let org = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = scope::resolve_mailbox_scope(&state.db, org, ctx.api_key_id.as_deref()).await?;
	scope::assert_mailbox_allowed(&scope, Some(&mailbox_id))?;
	controllers::create_draft(&state, org, &mailbox_id, body)
		.await
		.map(Json)
}
