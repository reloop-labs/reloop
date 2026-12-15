//! `PATCH /v1/mailboxes/{id}` (routes/mailbox/update-mailbox).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{
	db::{self, MailboxUpdate},
	errors,
	models::UpdateMailboxBody,
};
use crate::{
	extract::JsonBody,
	inbox_quota,
	models::{SuccessResponse, now_millis},
	scope::{assert_mailbox_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Update Mailbox
///
/// Update settings or status of an existing mailbox
#[utoipa::path(
	patch,
	path = "/v1/mailboxes/{id}",
	tag = "Mailboxes",
	operation_id = "patchApiInboxV1MailboxesById",
	params(
		("id" = String, Path, description = "Mailbox ID"),
	),
	request_body = UpdateMailboxBody,
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_mailbox(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
	JsonBody(body): JsonBody<UpdateMailboxBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_mailbox_allowed(&scope, Some(&id))?;

	let Some(mbx) = db::find_mailbox(&state.db, &id, &organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::mailbox_not_found(&id));
	};

	let update = MailboxUpdate {
		display_name: body.display_name,
		status: body.status.map(|s| s.as_str().to_string()),
		quota: body.quota,
	};
	if update == MailboxUpdate::default() {
		return Ok(Json(SuccessResponse {
			message: Some("No changes".to_string()),
			..SuccessResponse::with_id(id)
		}));
	}

	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	// Re-enabling (incl. a plan-suspended inbox) must fit the plan cap
	if update.status.as_deref() == Some("active") && mbx.status != "active" {
		inbox_quota::assert_can_activate_inbox(&mut tx, &organization_id, &id).await?;
	}
	db::update_mailbox(&mut tx, &id, &update, now_millis())
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;

	tracing::info!(mailbox_id = %id, update = ?update, "[MAILBOX] Updated mailbox");
	// `{ success, id, ...updateData }`; the schema keeps only `status`.
	Ok(Json(SuccessResponse {
		status: update.status,
		..SuccessResponse::with_id(id)
	}))
}
