//! `GET /v1/mailboxes/list` (routes/mailbox/list-mailboxes).

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{db, models::MailboxListItem};
use crate::{
	scope::{list_mailbox_filter, resolve_mailbox_scope},
	state::AppState,
};

/// List Mailboxes
///
/// Retrieve all mailboxes associated with the active organization
#[utoipa::path(
	get,
	path = "/v1/mailboxes/list",
	tag = "Mailboxes",
	operation_id = "getApiInboxV1MailboxesList",
	responses(
		(status = 200, description = "Response for status 200", body = Vec<MailboxListItem>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_mailboxes(
	State(state): State<AppState>,
	Auth(ctx): Auth,
) -> ApiResult<Json<Vec<MailboxListItem>>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	let mailbox_ids = list_mailbox_filter(&scope, None)?;
	if mailbox_ids.as_ref().is_some_and(Vec::is_empty) {
		return Ok(Json(Vec::new()));
	}
	let mailboxes = db::list_mailboxes(&state.db, &organization_id, mailbox_ids.as_deref())
		.await
		.map_err(ApiError::internal)?;
	Ok(Json(mailboxes.into_iter().map(Into::into).collect()))
}
