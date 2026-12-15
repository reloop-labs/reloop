//! Errors only the support routes return, worded as `support.controllers.ts`.

use reloop_service::ApiError;

pub fn conversation_not_found() -> ApiError {
	ApiError::new(404, "Conversation not found")
		.why("No support conversation exists with that id")
		.fix("Refresh the conversation list")
}

/// 403 for a customer touching someone else's thread; `why` names the
/// action, as each TS controller did.
pub fn forbidden(why: &'static str) -> ApiError {
	ApiError::new(403, "Forbidden")
		.why(why)
		.fix("Open support from your account")
}

pub const ACCESS_OWN: &str = "You can only access your own support conversations";
pub const SEND_OWN: &str = "You can only send messages in your own conversations";
pub const READ_OWN: &str = "You can only mark your own conversations as read";

pub fn body_required() -> ApiError {
	ApiError::new(400, "Message body is required")
		.why("Empty messages are not allowed")
		.fix("Type a message before sending")
}

pub fn body_too_long() -> ApiError {
	ApiError::new(400, "Message too long")
		.why("Messages are limited to 4000 characters")
		.fix("Shorten your message and retry")
}

pub fn conversation_closed() -> ApiError {
	ApiError::new(409, "Conversation is closed")
		.why("Messages cannot be sent to a closed conversation")
		.fix("Reopen the conversation or start a new one")
}

pub fn already_open() -> ApiError {
	ApiError::new(409, "User already has an open conversation")
		.why("Only one open support conversation is allowed per user")
		.fix("Close the other open conversation first")
}

pub fn load_failed() -> ApiError {
	ApiError::new(500, "Failed to load support conversation")
		.why("Conversation missing after insert")
		.fix("Retry the request")
}

pub fn update_failed() -> ApiError {
	ApiError::new(500, "Failed to update conversation")
		.why("Conversation missing after update")
		.fix("Retry the request")
}

pub fn mark_read_failed() -> ApiError {
	ApiError::new(500, "Failed to mark conversation as read")
		.why("Conversation missing after update")
		.fix("Retry the request")
}

pub fn origin_not_allowed(why: String) -> ApiError {
	ApiError::new(403, "WebSocket origin not allowed")
		.why(why)
		.fix("Open support chat from the Reloop console or dashboard")
}
