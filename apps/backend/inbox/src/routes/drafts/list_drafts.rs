//! `GET /v1/drafts/` (routes/drafts/drafts.routes.ts).

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth};

use super::{
	controllers,
	models::{DraftItem, ListDraftsQuery},
};
use crate::{extract::QueryParams, scope, state::AppState};

/// List Drafts
///
/// List compose drafts for the organization or mailbox
#[utoipa::path(
	get,
	path = "/v1/drafts/",
	tag = "Drafts",
	operation_id = "getApiInboxV1Drafts",
	params(ListDraftsQuery),
	responses(
		(status = 200, body = Vec<DraftItem>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_drafts(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	QueryParams(query): QueryParams<ListDraftsQuery>,
) -> ApiResult<Json<Vec<DraftItem>>> {
	let org = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = scope::resolve_mailbox_scope(&state.db, org, ctx.api_key_id.as_deref()).await?;
	if let Some(mailbox_id) = query.mailbox_id.as_deref().filter(|m| !m.is_empty()) {
		scope::assert_mailbox_allowed(&scope, Some(mailbox_id))?;
	}
	if let Some(thread_id) = query.thread_id.as_deref().filter(|t| !t.is_empty()) {
		scope::assert_thread_allowed(&state.db, &scope, org, thread_id).await?;
	}
	let drafts = controllers::list_drafts(&state, org, &query).await?;
	Ok(Json(
		drafts
			.into_iter()
			.filter(|d| scope::scope_allows_mailbox(&scope, Some(&d.mailbox_id)))
			.collect(),
	))
}
