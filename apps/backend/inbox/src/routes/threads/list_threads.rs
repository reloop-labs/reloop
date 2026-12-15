//! `GET /v1/threads/` (routes/threads/list-threads).

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth};

use super::models::ListThreadsQuery;
use crate::{
	extract::QueryParams,
	mailstore::{serialize::ThreadItem, service::list_threads as list},
	scope::{list_mailbox_filter, resolve_mailbox_scope},
	state::AppState,
};

/// List Threads
///
/// Retrieve email conversations (threads) for the active organization
#[utoipa::path(
	get,
	path = "/v1/threads/",
	tag = "Threads",
	operation_id = "getApiInboxV1Threads",
	params(ListThreadsQuery),
	responses(
		(status = 200, description = "Response for status 200", body = Vec<ThreadItem>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_threads(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	QueryParams(query): QueryParams<ListThreadsQuery>,
) -> ApiResult<Json<Vec<ThreadItem>>> {
	let query = query.parse()?;
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	// `listMailboxFilter(scope, mailboxId)` already narrows to the requested
	// mailbox, which `mailboxIds ?? (mailboxId ? [mailboxId] : undefined)`
	// would have picked otherwise.
	let mailbox_ids = match list_mailbox_filter(&scope, query.mailbox_id.as_deref())? {
		Some(ids) => Some(ids),
		None => query
			.mailbox_id
			.filter(|id| !id.is_empty())
			.map(|id| vec![id]),
	};
	let threads = list(
		&state,
		&organization_id,
		mailbox_ids.as_deref(),
		&query.options,
		query.end - query.start,
		query.start,
	)
	.await?;
	Ok(Json(threads))
}
