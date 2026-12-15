//! `GET /v1/drafts/{id}` (routes/drafts/drafts.routes.ts).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::{controllers, models::DraftItem};
use crate::{scope, state::AppState};

/// Get Draft
///
/// Get Draft
#[utoipa::path(
	get,
	path = "/v1/drafts/{id}",
	tag = "Drafts",
	operation_id = "getApiInboxV1DraftsById",
	params(
		("id" = String, Path),
	),
	responses(
		(status = 200, body = DraftItem),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_draft(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	Path(id): Path<String>,
) -> ApiResult<Json<DraftItem>> {
	let org = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = scope::resolve_mailbox_scope(&state.db, org, ctx.api_key_id.as_deref()).await?;
	scope::assert_draft_allowed(&state.db, &scope, org, &id).await?;
	controllers::get_draft(&state, &id, org).await.map(Json)
}
