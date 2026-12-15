//! `POST /v1/notes/` (routes/notes/notes.routes.ts).

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth};

use super::{
	controllers,
	models::{CreateNoteBody, NoteItem},
	validate,
};
use crate::{extract::JsonBody, scope, state::AppState};

/// Create Note
///
/// Create Note
#[utoipa::path(
	post,
	path = "/v1/notes/",
	tag = "Notes",
	operation_id = "postApiInboxV1Notes",
	request_body = CreateNoteBody,
	responses(
		(status = 200, body = NoteItem),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn create_note(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	JsonBody(body): JsonBody<CreateNoteBody>,
) -> ApiResult<Json<NoteItem>> {
	validate::create(&body)?;
	let org = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = scope::resolve_mailbox_scope(&state.db, org, ctx.api_key_id.as_deref()).await?;
	scope::assert_thread_allowed(&state.db, &scope, org, &body.thread_id).await?;
	controllers::create_note(&state, org, &body).await.map(Json)
}
