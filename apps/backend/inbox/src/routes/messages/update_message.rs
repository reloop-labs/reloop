//! `PATCH /v1/messages/{id}` (routes/messages/update-message), plus
//! `updateMessageController`, which the read and star routes share.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiResult, auth::Auth};

use super::{
	models::{MessageChanges, MessageUpdatedData, MessageUpdatedEvent, UpdateMessageBody},
	organization_id,
};
use crate::{
	extract::JsonBody,
	mailstore::{
		ids::to_thread_id,
		service::{self, MessagePatch},
	},
	models::SuccessResponse,
	scope::{self, assert_message_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Update Message Status
///
/// Update status attributes (isRead, isStarred, isSpam) of a message
#[utoipa::path(
	patch,
	path = "/v1/messages/{id}",
	tag = "Messages",
	operation_id = "patchApiInboxV1MessagesById",
	params(
		("id" = String, Path, description = "Message ID"),
	),
	request_body = UpdateMessageBody,
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_message(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
	JsonBody(body): JsonBody<UpdateMessageBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = organization_id(&ctx);
	let scope =
		resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	assert_message_allowed(&state.db, &scope, organization_id, &id).await?;
	let patch = MessagePatch {
		is_read: body.is_read,
		is_starred: body.is_starred,
		is_spam: body.is_spam,
	};
	update_message_controller(&state, &id, organization_id, patch)
		.await
		.map(Json)
}

/// `updateMessageController`: applies the defined fields, broadcasts
/// `message_updated` to the mailbox's sockets and answers
/// `{ success, id, ...changes, status? }` (`status` when `isSpam` changed).
/// Routes check the API key scope first; the mail store checks the
/// organization.
pub async fn update_message_controller(
	state: &AppState,
	id: &str,
	organization_id: &str,
	changes: MessagePatch,
) -> ApiResult<SuccessResponse> {
	if changes == MessagePatch::default() {
		return Ok(SuccessResponse {
			message: Some("No changes".into()),
			..SuccessResponse::with_id(id)
		});
	}

	let (mailbox, message) =
		service::update_message(state, organization_id, &scope::UNRESTRICTED, id, &changes).await?;
	let data = MessageChanges {
		is_read: changes.is_read,
		is_starred: changes.is_starred,
		is_spam: changes.is_spam,
		status: changes
			.is_spam
			.map(|spam| if spam { "spam" } else { "received" }),
	};
	// Non-blocking broadcast.
	state.rooms.broadcast_to_org(
		organization_id,
		&MessageUpdatedEvent {
			kind: "message_updated",
			data: MessageUpdatedData {
				id,
				thread_id: to_thread_id(&mailbox.id, &message.root),
				changes: &data,
			},
		},
		Some(&mailbox.id),
	);

	tracing::info!(
		"Updated message {id}: {}",
		serde_json::to_string(&data).unwrap_or_default()
	);
	Ok(SuccessResponse {
		is_read: data.is_read,
		is_starred: data.is_starred,
		is_spam: data.is_spam,
		status: data.status.map(str::to_string),
		..SuccessResponse::with_id(id)
	})
}
