//! The compose controllers' `createError` calls, with the TS wording.

use reloop_service::ApiError;

/// `send-message.controllers.ts`: `new Date(scheduledAt)` is invalid.
pub fn invalid_scheduled_at() -> ApiError {
	ApiError::new(400, "Invalid scheduledAt")
		.why("scheduledAt must be a valid ISO 8601 datetime")
		.fix("Provide a valid ISO timestamp")
}

/// `send-message.controllers.ts`: the insert returned no row.
pub fn queue_failed() -> ApiError {
	ApiError::new(500, "Failed to queue email")
		.why("Insert returned no row")
		.fix("Retry the request")
}

/// `cancel-pending.controllers.ts`.
pub fn pending_not_found(id: &str) -> ApiError {
	ApiError::new(404, "Pending email not found")
		.why(format!("Pending outbound email {id} was not found"))
		.fix("Verify the pending email ID")
}

/// `cancel-pending.controllers.ts`: only `pending` rows can be cancelled.
pub fn cannot_cancel(id: &str, status: &str) -> ApiError {
	ApiError::new(400, "Cannot cancel email")
		.why(format!("Pending outbound email {id} has status {status}"))
		.fix("Only emails with status pending can be cancelled")
}

/// `cancel-pending.controllers.ts`: the update returned no row.
pub fn cancel_failed() -> ApiError {
	ApiError::new(500, "Failed to cancel pending email")
		.why("Update returned no row")
		.fix("Retry the request")
}

/// Reply / reply-all / forward: neither a received message nor a sent log.
pub fn message_not_found(message_id: &str) -> ApiError {
	ApiError::new(404, "Message not found")
		.why(format!(
			"Message {message_id} was not found in your organization"
		))
		.fix("Verify the message ID")
}
