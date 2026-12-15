//! The thread controllers' own `createError` calls, with the TS wording.

use reloop_service::ApiError;

/// get-thread-attachment: no such attachment in the thread.
pub fn attachment_not_found(attachment_id: &str, thread_id: &str) -> ApiError {
	ApiError::new(404, "Attachment not found")
		.why(format!(
			"Attachment {attachment_id} was not found in thread {thread_id}"
		))
		.fix("Verify the attachment ID")
}
