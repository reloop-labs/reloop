//! `GET /v1/messages/{id}/raw` (routes/messages/get-raw-message).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::organization_id;
use crate::{
	mailstore::service::{self, RawMessage},
	scope::{self, assert_message_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Get Raw Message
///
/// Retrieve the raw, RFC822 formatted string content of a message
#[utoipa::path(
	get,
	path = "/v1/messages/{id}/raw",
	tag = "Messages",
	operation_id = "getApiInboxV1MessagesByIdRaw",
	params(
		("id" = String, Path, description = "Message ID"),
	),
	responses(
		(status = 200, description = "Response for status 200", body = RawMessage),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_raw_message(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
) -> ApiResult<Json<RawMessage>> {
	let organization_id = organization_id(&ctx);
	let scope =
		resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	assert_message_allowed(&state.db, &scope, organization_id, &id).await?;
	service::get_raw_message(&state, organization_id, &scope::UNRESTRICTED, &id)
		.await
		.map(Json)
}
