//! `GET /v1/mailboxes/{id}` (routes/mailbox/get-mailbox).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{db, errors, models::MailboxDetail};
use crate::{
	scope::{assert_mailbox_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Get Mailbox
///
/// Retrieve details of a specific mailbox by ID
#[utoipa::path(
	get,
	path = "/v1/mailboxes/{id}",
	tag = "Mailboxes",
	operation_id = "getApiInboxV1MailboxesById",
	params(
		("id" = String, Path, description = "Mailbox ID"),
	),
	responses(
		(status = 200, description = "Response for status 200", body = MailboxDetail),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_mailbox(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
) -> ApiResult<Json<MailboxDetail>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_mailbox_allowed(&scope, Some(&id))?;

	let mbx = db::find_mailbox(&state.db, &id, &organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::mailbox_not_found(&id))?;
	Ok(Json(mbx.into()))
}
