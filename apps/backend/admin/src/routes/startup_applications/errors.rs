//! Errors only the startup program routes return (TS wording).

use reloop_service::ApiError;

pub fn application_not_found(id: &str) -> ApiError {
	ApiError::new(404, "Application not found")
		.why(format!("No startup application with id {id}."))
		.fix("Check the id and try again.")
}

/// 409 for a second application while one from the same email is pending.
/// TS stored every submission, so one address could fill the review queue.
pub fn already_pending() -> ApiError {
	ApiError::new(409, "Application already pending")
		.why("An application from this email is already waiting for review.")
		.fix("Wait for our reply; we review every application.")
}
