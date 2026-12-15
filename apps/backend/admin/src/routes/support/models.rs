//! Request and response bodies of the support routes (`AdminModel.support*`).

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::models::{ConversationStatus, SupportConversation, SupportMessage};

/// `AdminModel.supportUnreadCountResponse`.
#[derive(Debug, Serialize, ToSchema)]
pub struct UnreadCountResponse {
	pub count: i64,
}

/// `AdminModel.supportConversationWithMessages`.
#[derive(Debug, Serialize, ToSchema)]
pub struct ConversationWithMessagesResponse {
	pub conversation: SupportConversation,
	pub messages: Vec<SupportMessage>,
}

/// `AdminModel.supportMyConversationResponse`.
#[derive(Debug, Serialize, ToSchema)]
pub struct MyConversationResponse {
	pub conversation: Option<SupportConversation>,
	pub messages: Vec<SupportMessage>,
}

/// `AdminModel.supportConversationsResponse`.
#[derive(Debug, Serialize, ToSchema)]
pub struct ConversationsResponse {
	pub items: Vec<SupportConversation>,
	pub total: i64,
}

/// `AdminModel.supportMessagesResponse`.
#[derive(Debug, Serialize, ToSchema)]
pub struct MessagesResponse {
	pub items: Vec<SupportMessage>,
	pub total: i64,
}

/// `{ conversation }` (mark read, status change).
#[derive(Debug, Serialize, ToSchema)]
pub struct ConversationResponse {
	pub conversation: SupportConversation,
}

/// `{ message, conversation }` (send message).
#[derive(Debug, Serialize, ToSchema)]
pub struct SentMessageResponse {
	pub message: SupportMessage,
	pub conversation: SupportConversation,
}

/// `AdminModel.updateSupportStatusBody`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateStatusBody {
	pub status: ConversationStatus,
}

/// `AdminModel.createSupportMessageBody` (1 to 4000 characters).
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateMessageBody {
	#[schema(min_length = 1, max_length = 4000)]
	pub body: String,
}

/// Query of `GET /v1/support/conversations`.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListConversationsQuery {
	/// 1 to 200, default 50.
	pub limit: Option<i64>,
	/// Default 0.
	pub offset: Option<i64>,
	/// Matches the customer's email or name.
	pub q: Option<String>,
	pub status: Option<ConversationStatus>,
}

/// Query of `GET /v1/support/conversations/{conversationId}/messages`.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListMessagesQuery {
	/// 1 to 200, default 50.
	pub limit: Option<i64>,
	/// Default 0.
	pub offset: Option<i64>,
}
