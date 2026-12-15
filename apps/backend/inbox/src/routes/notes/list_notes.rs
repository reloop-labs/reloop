//! `GET /v1/notes/` (routes/notes/notes.routes.ts).

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth};

use super::{
	controllers,
	models::{ListNotesQuery, NoteItem},
};
use crate::{extract::QueryParams, scope, state::AppState};

/// List Thread Notes
///
/// List Thread Notes
#[utoipa::path(
	get,
	path = "/v1/notes/",
	tag = "Notes",
	operation_id = "getApiInboxV1Notes",
	params(ListNotesQuery),
	responses(
		(status = 200, body = Vec<NoteItem>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_notes(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	QueryParams(query): QueryParams<ListNotesQuery>,
) -> ApiResult<Json<Vec<NoteItem>>> {
	let org = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = scope::resolve_mailbox_scope(&state.db, org, ctx.api_key_id.as_deref()).await?;
	scope::assert_thread_allowed(&state.db, &scope, org, &query.thread_id).await?;
	controllers::list_notes(&state, org, &query.thread_id)
		.await
		.map(Json)
}
