//! `GET /v1/mailboxes/selected` (routes/mailbox/selected-mailbox). Per user
//! and organization; no API key scope check, as in TS.

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{db, models::SelectedMailbox};
use crate::state::AppState;

/// Get selected mailbox
///
/// Returns the last mailbox (and folder) this user selected in the active organization. Null when nothing was saved yet.
#[utoipa::path(
	get,
	path = "/v1/mailboxes/selected",
	tag = "Mailboxes",
	operation_id = "getApiInboxV1MailboxesSelected",
	responses(
		(status = 200, description = "Response for status 200", body = SelectedMailbox),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_selected_mailbox(
	State(state): State<AppState>,
	Auth(ctx): Auth,
) -> ApiResult<Json<SelectedMailbox>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let user_id = ctx.user_id;

	let Some((mailbox_id, folder)) = db::find_selection(&state.db, &user_id, &organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Ok(Json(SelectedMailbox::none()));
	};

	// Mailbox may have been deleted or moved to another org (shared orgs).
	// Cascade delete normally removes the row, but guard against stale data.
	if !db::mailbox_in_organization(&state.db, &mailbox_id, &organization_id)
		.await
		.map_err(ApiError::internal)?
	{
		db::delete_selection(&state.db, &user_id, &organization_id)
			.await
			.map_err(ApiError::internal)?;
		return Ok(Json(SelectedMailbox::none()));
	}

	Ok(Json(SelectedMailbox {
		mailbox_id: Some(mailbox_id),
		folder: Some(folder),
	}))
}
