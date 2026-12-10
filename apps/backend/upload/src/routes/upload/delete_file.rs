//! `DELETE /v1/files/{fileId}`

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::AuthNoOrg};

use crate::{access::can_delete, app::AppState, db, errors, models::MessageResponse};

/// Delete an uploaded file
///
/// Deletes an uploaded file (soft delete). Any member of the organization the file was uploaded in can delete it.
#[utoipa::path(
	delete,
	path = "/v1/files/{fileId}",
	tag = "Upload",
	params(("fileId" = String, Path, description = "File ID")),
	responses(
		(status = 200, body = MessageResponse),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn delete_file(
	State(state): State<AppState>,
	AuthNoOrg(ctx): AuthNoOrg,
	Path(file_id): Path<String>,
) -> ApiResult<Json<MessageResponse>> {
	let failed = |e: &dyn std::fmt::Display| errors::delete_failed(&file_id, e);

	let Some(file) = db::find_live_by_id(&state.db, &file_id)
		.await
		.map_err(|e| failed(&e))?
	else {
		tracing::warn!(file_id, "File not found");
		return Err(errors::file_not_found(&file_id));
	};
	if !can_delete(&file.owner(), &ctx) {
		tracing::warn!(
			file_id,
			user_id = %ctx.user_id,
			organization_id = ?ctx.organization_id,
			file_owner_id = %file.user_id,
			file_organization_id = ?file.organization_id,
			"Unauthorized file delete attempt"
		);
		return Err(errors::forbidden(
			"You do not have permission to delete this file",
		));
	}
	let path = file.path;

	state
		.storage
		.delete(&path)
		.await
		.map_err(|e| failed(&format!("{e:#}")))?;
	db::soft_delete(&state.db, &file_id)
		.await
		.map_err(|e| failed(&e))?;

	tracing::info!(file_id, path, "File deleted successfully");
	Ok(Json(MessageResponse {
		message: "File deleted successfully".into(),
	}))
}
