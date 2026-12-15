//! `DELETE /v1/mailboxes/{id}` (routes/mailbox/delete-mailbox).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::Auth, bus::events};

use super::{db, errors, models::MailboxEvent};
use crate::{
	mailstore::service::purge_mailbox,
	models::SuccessResponse,
	scope::{assert_mailbox_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Delete Mailbox
///
/// Permanently delete a mailbox and its associated emails
#[utoipa::path(
	delete,
	path = "/v1/mailboxes/{id}",
	tag = "Mailboxes",
	operation_id = "deleteApiInboxV1MailboxesById",
	params(
		("id" = String, Path, description = "Mailbox ID"),
	),
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn delete_mailbox(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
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

	// Mail first: if Dovecot cannot be cleared the request fails (503) and the
	// mailbox stays, so its mail and Sieve rules are never orphaned or handed
	// to a future mailbox with the same address.
	purge_mailbox(&state, &mbx.email).await?;
	db::delete_mailbox(&state.db, &id)
		.await
		.map_err(ApiError::internal)?;

	state
		.bus
		.publish(
			events::MAILBOX_DELETED,
			&MailboxEvent {
				mailbox_id: &id,
				organization_id: &organization_id,
				email: &mbx.email,
			},
		)
		.await
		.map_err(ApiError::internal)?;

	tracing::info!(mailbox_id = %id, organization_id = %organization_id, "[MAILBOX] Deleted mailbox");
	Ok(Json(SuccessResponse::ok()))
}
