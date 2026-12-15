//! `POST /v1/messages/batch` (routes/messages/batch-get-messages).

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth};

use super::{
	errors,
	models::{BATCH_MAX_IDS, BatchGetMessagesBody},
	organization_id,
};
use crate::{
	extract::JsonBody,
	mailstore::{serialize::MessageItem, service},
	scope::{self, assert_messages_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Batch Get Messages
///
/// Retrieve multiple email messages by their IDs (max 100)
#[utoipa::path(
	post,
	path = "/v1/messages/batch",
	tag = "Messages",
	operation_id = "postApiInboxV1MessagesBatch",
	request_body = BatchGetMessagesBody,
	responses(
		(status = 200, description = "Response for status 200", body = Vec<MessageItem>),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn batch_get_messages(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	JsonBody(body): JsonBody<BatchGetMessagesBody>,
) -> ApiResult<Json<Vec<MessageItem>>> {
	if body.ids.len() > BATCH_MAX_IDS {
		return Err(errors::invalid(
			"body",
			"/ids",
			"Expected array length to be less or equal to 100",
		));
	}
	let organization_id = organization_id(&ctx);
	let scope =
		resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	assert_messages_allowed(&state.db, &scope, organization_id, &body.ids).await?;
	service::get_messages(&state, organization_id, &scope::UNRESTRICTED, &body.ids)
		.await
		.map(Json)
}
