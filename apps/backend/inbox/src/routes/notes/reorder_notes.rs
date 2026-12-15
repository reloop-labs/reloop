//! `POST /v1/notes/reorder` (routes/notes/notes.routes.ts).

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth};

use super::{
	controllers,
	models::{NoteItem, ReorderNotesBody},
	validate,
};
use crate::{extract::JsonBody, scope, state::AppState};

/// Reorder Notes
///
/// Reorder Notes
#[utoipa::path(
	post,
	path = "/v1/notes/reorder",
	tag = "Notes",
	operation_id = "postApiInboxV1NotesReorder",
	request_body = ReorderNotesBody,
	responses(
		(status = 200, body = Vec<NoteItem>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn reorder_notes(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	JsonBody(body): JsonBody<ReorderNotesBody>,
) -> ApiResult<Json<Vec<NoteItem>>> {
	validate::reorder(&body)?;
	let org = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = scope::resolve_mailbox_scope(&state.db, org, ctx.api_key_id.as_deref()).await?;
	scope::assert_thread_allowed(&state.db, &scope, org, &body.thread_id).await?;
	controllers::reorder_notes(&state, org, &body.thread_id, &body.ordered_ids)
		.await
		.map(Json)
}
