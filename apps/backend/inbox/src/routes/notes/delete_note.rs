//! `DELETE /v1/notes/{id}` (routes/notes/notes.routes.ts).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::controllers;
use crate::{models::SuccessResponse, scope, state::AppState};

/// Delete Note
///
/// Delete Note
#[utoipa::path(
	delete,
	path = "/v1/notes/{id}",
	tag = "Notes",
	operation_id = "deleteApiInboxV1NotesById",
	params(
		("id" = String, Path),
	),
	responses(
		(status = 200, body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn delete_note(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	Path(id): Path<String>,
) -> ApiResult<Json<SuccessResponse>> {
	let org = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = scope::resolve_mailbox_scope(&state.db, org, ctx.api_key_id.as_deref()).await?;
	scope::assert_note_allowed(&state.db, &scope, org, &id).await?;
	controllers::delete_note(&state, &id, org).await.map(Json)
}
