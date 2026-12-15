//! The label controllers' own `createError` calls, with the TS wording.

use reloop_service::ApiError;

pub fn create_failed() -> ApiError {
	ApiError::new(500, "Failed to create label")
		.why("Insert returned no row")
		.fix("Retry the request")
}

pub fn label_not_found(label_id: &str) -> ApiError {
	ApiError::new(404, "Label not found")
		.why(format!("Label {label_id} was not found"))
		.fix("Verify the label ID")
}

pub fn update_failed() -> ApiError {
	ApiError::new(500, "Failed to update label")
		.why("Update returned no row")
		.fix("Retry the request")
}

/// assign: the label is for a different inbox than the thread.
pub fn label_other_inbox(label_id: &str, thread_id: &str) -> ApiError {
	ApiError::new(400, "Label belongs to another inbox")
		.why(format!(
			"Label {label_id} is for a different inbox than thread {thread_id}"
		))
		.fix("Use a label created for this thread's inbox")
}
