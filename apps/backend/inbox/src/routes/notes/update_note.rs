//! `PATCH /v1/notes/{id}` (routes/notes/notes.routes.ts).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::{
	controllers,
	models::{NoteItem, UpdateNoteBody},
	validate,
};
use crate::{extract::JsonBody, scope, state::AppState};

/// Update Note
///
/// Update Note
#[utoipa::path(
	patch,
	path = "/v1/notes/{id}",
	tag = "Notes",
	operation_id = "patchApiInboxV1NotesById",
	params(
		("id" = String, Path),
	),
	request_body = UpdateNoteBody,
	responses(
		(status = 200, body = NoteItem),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_note(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	Path(id): Path<String>,
	JsonBody(body): JsonBody<UpdateNoteBody>,
) -> ApiResult<Json<NoteItem>> {
	validate::update(&body)?;
	let org = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = scope::resolve_mailbox_scope(&state.db, org, ctx.api_key_id.as_deref()).await?;
	scope::assert_note_allowed(&state.db, &scope, org, &id).await?;
	controllers::update_note(&state, &id, org, body)
		.await
		.map(Json)
}
