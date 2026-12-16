//! Support chat, ported from `apps/backend/admin/src/routes/admin/support/`:
//! `support.route.ts` (this file), `support.controllers.ts` (`service.rs`),
//! `support.ws.ts` (`ws.rs`), `support.ws-guard.ts` and `support.rooms.ts`
//! (`hub.rs`).
//!
//! Customers use their own thread with a session cookie (`AuthSupport`);
//! platform admins see and answer every thread. Changes are pushed to open
//! sockets through `state.support`.

mod db;
mod errors;
pub mod hub;
mod models;
mod restriction;
pub mod service;
mod ws;

use axum::{
	Json, Router,
	extract::{Path, State},
	response::{IntoResponse, Response},
	routing::{get, post},
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{
		AuthAdmin,
		support::{AuthSupport, SupportAuth},
	},
	error::ApiFieldError,
};
use utoipa::OpenApi;

use self::restriction::__path_get_restriction;
pub use self::restriction::get_restriction;
#[cfg(test)]
pub use self::restriction::view as restriction_view;
pub use self::ws::support_ws;
use self::{
	hub::ConversationUpdate,
	models::{
		ConversationResponse, ConversationWithMessagesResponse, ConversationsResponse,
		CreateMessageBody, ListConversationsQuery, ListMessagesQuery, MessagesResponse,
		MyConversationResponse, SentMessageResponse, UnreadCountResponse, UpdateStatusBody,
	},
	service::{ConversationViews, MAX_MESSAGE_LEN, NewMessage},
};
use crate::{
	extract::{JsonBody, QueryParams, default_page, js_len},
	models::SenderRole,
	state::AppState,
};

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	get_unread_count,
	get_restriction,
	open_my_conversation,
	get_my_conversation,
	list_conversations,
	get_conversation,
	list_messages,
	mark_read,
	send_message,
	update_conversation_status
))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/support/unread-count", get(get_unread_count))
		.route("/v1/support/restriction", get(get_restriction))
		.route(
			"/v1/support/conversations",
			post(open_my_conversation).get(list_conversations),
		)
		.route("/v1/support/conversations/me", get(get_my_conversation))
		.route(
			"/v1/support/conversations/{conversationId}",
			get(get_conversation).patch(update_conversation_status),
		)
		.route(
			"/v1/support/conversations/{conversationId}/messages",
			get(list_messages).post(send_message),
		)
		.route(
			"/v1/support/conversations/{conversationId}/read",
			post(mark_read),
		)
		.route("/v1/support/ws", get(support_ws))
}

async fn conn(state: &AppState) -> ApiResult<sqlx::pool::PoolConnection<sqlx::Postgres>> {
	state.db.acquire().await.map_err(ApiError::internal)
}

/// Pushes both views of a changed conversation: the admin view to the lobby
/// and room admins, the customer view to the customer.
fn broadcast(state: &AppState, conversation_id: &str, views: &ConversationViews) {
	state
		.support
		.broadcast_conversation_update(ConversationUpdate {
			conversation_id,
			conversation_for_admin: &views.for_admin,
			conversation_for_user: &views.for_user,
			message: None,
		});
}

/// Get unread support message count for current user
///
/// For a customer, admin replies in their open conversation they have not
/// read yet; for a platform admin, unread customer messages across every
/// open conversation. Session cookie (`AuthSupport`).
#[utoipa::path(
	get,
	path = "/v1/support/unread-count",
	tag = "Support",
	operation_id = "getApiAdminV1SupportUnread-count",
	responses(
		(status = 200, body = UnreadCountResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_unread_count(
	AuthSupport(auth): AuthSupport,
	State(state): State<AppState>,
) -> ApiResult<Json<UnreadCountResponse>> {
	let mut conn = conn(&state).await?;
	let count = service::unread_count(&mut conn, &auth.ctx.user_id, auth.is_platform_admin).await?;
	Ok(Json(UnreadCountResponse { count }))
}

/// Get or create open support conversation for current user
///
/// Returns the caller's open conversation with its latest messages, opening
/// one (tied to the active organization, if any) when there is none. A new
/// conversation is announced to admins watching the support desk.
#[utoipa::path(
	post,
	path = "/v1/support/conversations",
	tag = "Support",
	operation_id = "postApiAdminV1SupportConversations",
	responses(
		(status = 200, body = ConversationWithMessagesResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn open_my_conversation(
	AuthSupport(auth): AuthSupport,
	State(state): State<AppState>,
) -> ApiResult<Json<ConversationWithMessagesResponse>> {
	let mut conn = conn(&state).await?;
	let result = service::get_or_create_my_conversation(
		&mut conn,
		&auth.ctx.user_id,
		auth.ctx.organization_id.as_deref(),
	)
	.await?;
	// Only a new thread is announced; never a customer-side (zeroed) view
	// that would wipe the admins' unread count.
	if result.created {
		state.support.broadcast_to_lobby(&serde_json::json!({
			"type": "conversation_updated",
			"conversation": result.conversation_for_admin,
		}));
	}
	Ok(Json(ConversationWithMessagesResponse {
		conversation: result.conversation,
		messages: result.messages,
	}))
}

/// Get current user's open support conversation
///
/// The caller's open conversation and its latest messages, or a null
/// conversation when they have none. Does not create one.
#[utoipa::path(
	get,
	path = "/v1/support/conversations/me",
	tag = "Support",
	operation_id = "getApiAdminV1SupportConversationsMe",
	responses(
		(status = 200, body = MyConversationResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_my_conversation(
	AuthSupport(auth): AuthSupport,
	State(state): State<AppState>,
) -> ApiResult<Json<MyConversationResponse>> {
	let mut conn = conn(&state).await?;
	let mine = service::get_my_conversation(&mut conn, &auth.ctx.user_id).await?;
	Ok(Json(MyConversationResponse {
		conversation: mine.conversation,
		messages: mine.messages,
	}))
}

/// List support conversations (platform admin)
///
/// Every customer's conversations, most recent activity first, filtered by
/// status and by a search on the customer's email or name. Platform admin
/// only (`AuthAdmin`).
#[utoipa::path(
	get,
	path = "/v1/support/conversations",
	tag = "Support",
	operation_id = "getApiAdminV1SupportConversations",
	params(ListConversationsQuery),
	responses(
		(status = 200, body = ConversationsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_conversations(
	AuthAdmin(_ctx): AuthAdmin,
	State(state): State<AppState>,
	QueryParams(query): QueryParams<ListConversationsQuery>,
) -> ApiResult<Json<ConversationsResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let mut conn = conn(&state).await?;
	let (items, total) = service::list_conversations(
		&mut conn,
		query.status,
		query.q.as_deref(),
		page.limit,
		page.offset,
	)
	.await?;
	Ok(Json(ConversationsResponse { items, total }))
}

/// Get support conversation with messages
///
/// One conversation and its latest 200 messages. Customers may only open
/// their own (403); platform admins any.
#[utoipa::path(
	get,
	path = "/v1/support/conversations/{conversationId}",
	tag = "Support",
	operation_id = "getApiAdminV1SupportConversationsByConversationId",
	params(("conversationId" = String, Path)),
	responses(
		(status = 200, body = ConversationWithMessagesResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_conversation(
	AuthSupport(auth): AuthSupport,
	State(state): State<AppState>,
	Path(conversation_id): Path<String>,
) -> ApiResult<Json<ConversationWithMessagesResponse>> {
	let mut conn = conn(&state).await?;
	let (conversation, messages) = service::get_conversation(
		&mut conn,
		&conversation_id,
		&auth.ctx.user_id,
		auth.is_platform_admin,
	)
	.await?;
	Ok(Json(ConversationWithMessagesResponse {
		conversation,
		messages,
	}))
}

/// List messages in a support conversation
///
/// A page of a conversation's messages: `offset` pages back from the newest,
/// and each page is in chronological order. Customers may only read their
/// own conversations.
#[utoipa::path(
	get,
	path = "/v1/support/conversations/{conversationId}/messages",
	tag = "Support",
	operation_id = "getApiAdminV1SupportConversationsByConversationIdMessages",
	params(("conversationId" = String, Path), ListMessagesQuery),
	responses(
		(status = 200, body = MessagesResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_messages(
	AuthSupport(auth): AuthSupport,
	State(state): State<AppState>,
	Path(conversation_id): Path<String>,
	QueryParams(query): QueryParams<ListMessagesQuery>,
) -> ApiResult<Json<MessagesResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let mut conn = conn(&state).await?;
	let (items, total) = service::list_messages(
		&mut conn,
		&conversation_id,
		&auth.ctx.user_id,
		auth.is_platform_admin,
		page.limit,
		page.offset,
	)
	.await?;
	Ok(Json(MessagesResponse { items, total }))
}

/// Mark a support conversation as read
///
/// Marks the conversation read up to now for the caller's side (customer or
/// support) and pushes the new unread counts to open sockets.
#[utoipa::path(
	post,
	path = "/v1/support/conversations/{conversationId}/read",
	tag = "Support",
	operation_id = "postApiAdminV1SupportConversationsByConversationIdRead",
	params(("conversationId" = String, Path)),
	responses(
		(status = 200, body = ConversationResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn mark_read(
	AuthSupport(auth): AuthSupport,
	State(state): State<AppState>,
	Path(conversation_id): Path<String>,
) -> ApiResult<Json<ConversationResponse>> {
	let mut conn = conn(&state).await?;
	let views = service::mark_read(
		&mut conn,
		&conversation_id,
		&auth.ctx.user_id,
		auth.is_platform_admin,
	)
	.await?;
	broadcast(&state, &conversation_id, &views);
	Ok(Json(ConversationResponse {
		conversation: views.for_viewer(auth.is_platform_admin).clone(),
	}))
}

/// Send a support message (REST fallback)
///
/// Posts a message (1 to 4000 characters, trimmed) as the customer, or as
/// support for a platform admin, and pushes it to open sockets. A customer
/// message also alerts the team in Slack. 409 when the conversation is
/// closed.
#[utoipa::path(
	post,
	path = "/v1/support/conversations/{conversationId}/messages",
	tag = "Support",
	operation_id = "postApiAdminV1SupportConversationsByConversationIdMessages",
	params(("conversationId" = String, Path)),
	request_body = CreateMessageBody,
	responses(
		(status = 200, body = SentMessageResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn send_message(
	AuthSupport(auth): AuthSupport,
	State(state): State<AppState>,
	Path(conversation_id): Path<String>,
	JsonBody(body): JsonBody<CreateMessageBody>,
) -> Result<Json<SentMessageResponse>, Response> {
	check_message_schema(&body.body).map_err(IntoResponse::into_response)?;
	if let Some(limited) =
		service::check_send_limit(&state.redis, &auth.ctx.user_id, auth.is_platform_admin).await
	{
		return Err(crate::route_limit::limited_response(
			&service::SEND_LIMIT,
			&limited,
		));
	}
	send_message_inner(&state, &auth, &conversation_id, &body.body)
		.await
		.map(Json)
		.map_err(IntoResponse::into_response)
}

async fn send_message_inner(
	state: &AppState,
	auth: &SupportAuth,
	conversation_id: &str,
	body: &str,
) -> ApiResult<SentMessageResponse> {
	let conversation_id = conversation_id.to_string();
	let mut conn = conn(state).await?;
	let created = service::create_message(
		state,
		&mut conn,
		NewMessage {
			conversation_id: &conversation_id,
			sender_user_id: &auth.ctx.user_id,
			sender_role: if auth.is_platform_admin {
				SenderRole::Admin
			} else {
				SenderRole::User
			},
			body,
			is_platform_admin: auth.is_platform_admin,
		},
	)
	.await?;
	state
		.support
		.broadcast_conversation_update(ConversationUpdate {
			conversation_id: &conversation_id,
			conversation_for_admin: &created.conversation_for_admin,
			conversation_for_user: &created.conversation_for_user,
			message: Some(&created.message),
		});
	let conversation = created.for_sender(auth.is_platform_admin).clone();
	Ok(SentMessageResponse {
		message: created.message.for_viewer(auth.is_platform_admin),
		conversation,
	})
}

/// `createSupportMessageBody`'s `minLength: 1, maxLength: 4000` (422).
fn check_message_schema(body: &str) -> ApiResult<()> {
	let len = js_len(body);
	let message = if len == 0 {
		"must NOT have fewer than 1 characters"
	} else if len > MAX_MESSAGE_LEN {
		"must NOT have more than 4000 characters"
	} else {
		return Ok(());
	};
	Err(ApiError::validation(
		"request body",
		vec![ApiFieldError {
			path: "/body".into(),
			message: message.into(),
		}],
	))
}

/// Update support conversation status
///
/// Opens or closes a conversation; the change is recorded in the admin
/// audit log. Reopening fails with 409 while the customer has another open
/// conversation. Platform admin only (`AuthAdmin`).
#[utoipa::path(
	patch,
	path = "/v1/support/conversations/{conversationId}",
	tag = "Support",
	operation_id = "patchApiAdminV1SupportConversationsByConversationId",
	params(("conversationId" = String, Path)),
	request_body = UpdateStatusBody,
	responses(
		(status = 200, body = ConversationResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_conversation_status(
	AuthAdmin(ctx): AuthAdmin,
	State(state): State<AppState>,
	Path(conversation_id): Path<String>,
	JsonBody(body): JsonBody<UpdateStatusBody>,
) -> ApiResult<Json<ConversationResponse>> {
	let mut conn = conn(&state).await?;
	let views =
		service::update_status(&mut conn, &conversation_id, body.status, &ctx.user_id).await?;
	broadcast(&state, &conversation_id, &views);
	Ok(Json(ConversationResponse {
		conversation: views.for_admin,
	}))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn message_bodies_follow_the_typebox_schema() {
		assert!(check_message_schema("hi").is_ok());
		assert!(check_message_schema(&"x".repeat(4000)).is_ok());
		let empty = check_message_schema("").unwrap_err();
		assert_eq!(empty.status, 422);
		assert_eq!(empty.body.errors.unwrap()[0].path, "/body");
		assert!(check_message_schema(&"x".repeat(4001)).is_err());
		// Whitespace passes the schema; the controller answers 400 for it.
		assert!(check_message_schema("   ").is_ok());
	}
}
