//! The `createError` calls of `notes.controllers.ts`, with the TS wording.

use reloop_service::ApiError;

pub fn note_not_found(id: &str) -> ApiError {
	ApiError::new(404, "Note not found")
		.why(format!("Note {id} was not found"))
		.fix("Verify the note ID")
}

pub fn create_failed() -> ApiError {
	ApiError::new(500, "Failed to create note")
		.why("Insert returned no row")
		.fix("Retry the request")
}

pub fn update_failed() -> ApiError {
	ApiError::new(500, "Failed to update note")
		.why("Update returned no row")
		.fix("Retry the request")
}
