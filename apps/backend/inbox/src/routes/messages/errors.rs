//! The messages controllers' own `createError` calls, with the TS wording.

use reloop_service::ApiError;

use crate::extract::field_error;

/// `attachmentNotFound` (get-message-attachment.controllers.ts).
pub fn attachment_not_found(message_id: &str, attachment_id: &str) -> ApiError {
	ApiError::new(404, "Attachment not found")
		.why(format!(
			"Attachment {attachment_id} was not found on message {message_id}"
		))
		.fix("Verify the attachment ID")
}

/// An `eml_` message the organization does not have (get-message-attachment
/// controllers).
pub fn message_not_found(message_id: &str) -> ApiError {
	ApiError::new(404, "Message not found")
		.why(format!(
			"Message {message_id} was not found in your organization"
		))
		.fix("Verify the message ID and ensure it belongs to your organization")
}

/// A query or body field that fails its TypeBox schema (Elysia's 422).
pub fn invalid(on: &str, path: &str, message: &str) -> ApiError {
	ApiError::validation(on, vec![field_error(path, message)])
}
