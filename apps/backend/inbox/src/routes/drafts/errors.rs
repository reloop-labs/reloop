//! The `createError` calls of `drafts.controllers.ts`, with the TS wording.

use reloop_service::ApiError;

pub fn draft_not_found(id: &str) -> ApiError {
	ApiError::new(404, "Draft not found")
		.why(format!("Draft {id} was not found"))
		.fix("Verify the draft ID")
}

pub fn create_failed() -> ApiError {
	ApiError::new(500, "Failed to create draft")
		.why("Insert returned no row")
		.fix("Retry the request")
}

pub fn update_failed() -> ApiError {
	ApiError::new(500, "Failed to update draft")
		.why("Update returned no row")
		.fix("Retry the request")
}
