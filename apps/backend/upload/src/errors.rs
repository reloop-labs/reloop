//! This service's errors. Each is an `ApiError` with a fixed message and a
//! `why` / `fix` for the caller.

use axum::http::StatusCode;
use reloop_service::ApiError;

pub fn file_not_found(file_id: &str) -> ApiError {
	ApiError::new(404, "File not found")
		.why(format!(
			"The file with ID \"{file_id}\" was not found or you don't have permission to access it."
		))
		.fix("Verify the file ID and ensure it exists and has not been deleted.")
}

pub fn file_too_large(size: usize, max_size: usize) -> ApiError {
	let mb = |bytes: usize| bytes as f64 / 1024.0 / 1024.0;
	ApiError::new(400, "File size exceeds maximum allowed size")
		.why(format!(
			"The uploaded file size ({:.2}MB) exceeds the maximum allowed limit of {:.0}MB.",
			mb(size),
			mb(max_size)
		))
		.fix("Please compress or resize the file to be under the limit before uploading.")
}

pub fn invalid_file_type(mime_type: &str, allowed: &[&str]) -> ApiError {
	ApiError::new(400, "Invalid file type. Only images are allowed")
		.why(format!("The file type \"{mime_type}\" is not supported."))
		.fix(format!("Allowed mime types are: {}.", allowed.join(", ")))
}

pub fn no_file_provided() -> ApiError {
	ApiError::new(400, "No file provided")
		.why("The request did not contain any file in the 'file' field of the multipart form data.")
		.fix("Ensure you are sending a multipart form-data request containing a 'file' parameter with the file data.")
}

/// The request body could not be read as multipart form data.
pub fn unreadable_body(status: StatusCode, error: impl std::fmt::Display) -> ApiError {
	if status == StatusCode::PAYLOAD_TOO_LARGE {
		ApiError::new(413, "Payload too large").why(error.to_string())
	} else {
		ApiError::malformed_body()
	}
}

pub fn forbidden(why: &str) -> ApiError {
	ApiError::new(403, "Unauthorized access")
		.why(why)
		.fix("Ensure you have the required permissions to perform this action")
}

pub fn delete_failed(file_id: &str, error: impl std::fmt::Display) -> ApiError {
	// The cause is logged, not returned: it can name buckets, hosts or SQL.
	tracing::error!(file_id, error = %error, "Failed to delete file");
	ApiError::new(500, "Failed to delete file")
		.why(format!("Could not delete file \"{file_id}\"."))
		.fix("Please try again later or contact support if the issue persists.")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn size_message_matches_typescript_formatting() {
		let error = file_too_large(12 * 1024 * 1024 + 5000, 10 * 1024 * 1024);
		assert_eq!(
			error.body.why.as_deref(),
			Some("The uploaded file size (12.00MB) exceeds the maximum allowed limit of 10MB.")
		);
	}
}
