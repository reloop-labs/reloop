//! `PUT /v1/mailboxes/selected` (routes/mailbox/selected-mailbox). Per user
//! and organization; no API key scope check, as in TS.

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{
	db, errors,
	models::{SaveSelectedMailboxBody, SelectedMailbox},
};
use crate::{extract::JsonBody, models::now_millis, state::AppState};

/// `(folder ?? "inbox").slice(0, 64) || "inbox"`: the first 64 UTF-16 units.
pub fn normalize_folder(folder: Option<&str>) -> String {
	let folder = folder.unwrap_or("inbox");
	let units: Vec<u16> = folder.encode_utf16().take(64).collect();
	let sliced = String::from_utf16_lossy(&units);
	if sliced.is_empty() {
		"inbox".to_string()
	} else {
		sliced
	}
}

/// Save selected mailbox
///
/// Persists the user's selected mailbox (and folder) scoped to the user + active organization.
#[utoipa::path(
	put,
	path = "/v1/mailboxes/selected",
	tag = "Mailboxes",
	operation_id = "putApiInboxV1MailboxesSelected",
	request_body = SaveSelectedMailboxBody,
	responses(
		(status = 200, description = "Response for status 200", body = SelectedMailbox),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn save_selected_mailbox(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	JsonBody(body): JsonBody<SaveSelectedMailboxBody>,
) -> ApiResult<Json<SelectedMailbox>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let user_id = ctx.user_id;

	if !db::mailbox_in_organization(&state.db, &body.mailbox_id, &organization_id)
		.await
		.map_err(ApiError::internal)?
	{
		return Err(errors::mailbox_not_found(&body.mailbox_id));
	}

	let folder = normalize_folder(body.folder.as_deref());
	db::upsert_selection(
		&state.db,
		&user_id,
		&organization_id,
		&body.mailbox_id,
		&folder,
		now_millis(),
	)
	.await
	.map_err(ApiError::internal)?;

	Ok(Json(SelectedMailbox {
		mailbox_id: Some(body.mailbox_id),
		folder: Some(folder),
	}))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn folder_defaults_and_truncates_like_js() {
		assert_eq!(normalize_folder(None), "inbox");
		assert_eq!(normalize_folder(Some("")), "inbox");
		assert_eq!(normalize_folder(Some("starred")), "starred");
		assert_eq!(normalize_folder(Some(&"x".repeat(80))), "x".repeat(64));
		// 63 ASCII units + an emoji (2 units): the slice keeps half of it.
		let folder = format!("{}😀", "a".repeat(63));
		assert_eq!(
			normalize_folder(Some(&folder)),
			format!("{}\u{FFFD}", "a".repeat(63))
		);
	}
}
