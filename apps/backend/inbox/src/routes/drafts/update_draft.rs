//! `PATCH /v1/drafts/{id}` (routes/drafts/drafts.routes.ts).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::{
	controllers,
	models::{DraftBody, DraftItem},
};
use crate::{extract::JsonBody, scope, state::AppState};

/// Update Draft
///
/// Update Draft
#[utoipa::path(
	patch,
	path = "/v1/drafts/{id}",
	tag = "Drafts",
	operation_id = "patchApiInboxV1DraftsById",
	params(
		("id" = String, Path),
	),
	request_body = DraftBody,
	responses(
		(status = 200, body = DraftItem),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_draft(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	Path(id): Path<String>,
	JsonBody(body): JsonBody<DraftBody>,
) -> ApiResult<Json<DraftItem>> {
	let org = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = scope::resolve_mailbox_scope(&state.db, org, ctx.api_key_id.as_deref()).await?;
	scope::assert_draft_allowed(&state.db, &scope, org, &id).await?;
	if let Some(mailbox_id) = body.mailbox_id.as_deref().filter(|m| !m.is_empty()) {
		scope::assert_mailbox_allowed(&scope, Some(mailbox_id))?;
	}
	controllers::update_draft(&state, &id, org, body)
		.await
		.map(Json)
}
