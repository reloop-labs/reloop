//! This service's errors: the TS `TemplateErrors` (`error/template.error.ts`),
//! same status, message, why and fix. The renderer's own errors live in
//! `render`.

use reloop_service::{ApiError, error::ApiFieldError};

pub fn not_found(id: &str) -> ApiError {
	ApiError::new(404, "Template not found")
		.why(format!("Template with id \"{id}\" not found"))
		.fix("Verify the template ID and ensure it exists and has not been deleted.")
}

pub fn slug_not_found(slug: &str) -> ApiError {
	ApiError::new(404, "Template not found")
		.why(format!(
			"No template with slug \"{slug}\" exists in this organization."
		))
		.fix("Verify the slug; it is shown under the template name in the dashboard.")
}

pub fn slug_taken(slug: &str) -> ApiError {
	ApiError::new(409, "Template slug already in use")
		.why(format!(
			"Another template in this organization already uses the slug \"{slug}\"."
		))
		.fix("Choose a different slug, or omit it to have one generated from the name.")
}

pub fn invalid_slug(slug: &str) -> ApiError {
	ApiError::new(400, "Invalid template slug")
		.why(format!("\"{slug}\" is not a valid slug."))
		.fix(
			"Use lowercase letters, numbers, and single dashes (e.g. welcome-email), up to 128 characters.",
		)
}

pub fn name_required() -> ApiError {
	ApiError::new(400, "Template name is required")
		.why("The request did not contain a valid template name.")
		.fix("Provide a non-empty name string in the request body.")
}

pub fn version_not_found_by_id(version_id: &str) -> ApiError {
	ApiError::new(404, "Version not found")
		.why(format!(
			"Version with ID \"{version_id}\" was not found or doesn't belong to this template."
		))
		.fix("Verify the version ID.")
}

pub fn delete_failed(reason: &str) -> ApiError {
	ApiError::new(400, "Cannot delete template version")
		.why(reason)
		.fix("Ensure the version is not the active version of the template.")
}

pub fn create_failed(message: Option<&str>) -> ApiError {
	ApiError::new(500, message.unwrap_or("Failed to create template"))
		.why("An unexpected error occurred while inserting the template into the database.")
		.fix("Please try again later or contact support if the issue persists.")
}

pub fn update_failed(id: &str) -> ApiError {
	ApiError::new(500, "Failed to update template")
		.why(format!(
			"An unexpected error occurred while updating the template \"{id}\"."
		))
		.fix("Please try again later or contact support if the issue persists.")
}

pub fn restore_failed(id: &str, version_id: &str) -> ApiError {
	ApiError::new(500, "Failed to restore template version")
		.why(format!(
			"An unexpected error occurred while restoring template \"{id}\" to version \"{version_id}\"."
		))
		.fix("Please try again later or contact support if the issue persists.")
}

pub const TEST_FAILED_FIX: &str =
	"Check your SMTP configuration, sender address, and recipient address.";

pub fn test_failed(why: impl Into<String>, fix: Option<&str>) -> ApiError {
	ApiError::new(400, "Failed to send test email")
		.why(why)
		.fix(fix.unwrap_or(TEST_FAILED_FIX))
}

pub fn sender_not_allowed(from: &str) -> ApiError {
	ApiError::new(403, "Sender not allowed for this API key")
		.why(format!(
			"This API key is restricted to specific sender domains or addresses, and \"{from}\" is not one of them."
		))
		.fix("Send the test from an address the key is scoped to, or use an unrestricted key or a dashboard session.")
}

pub fn rate_limited(what: &str, retry_after_seconds: i64) -> ApiError {
	ApiError::new(429, "Too many requests")
		.why(format!(
			"The {what} limit for this organization or user was reached."
		))
		.fix(format!("Wait {retry_after_seconds} seconds and retry."))
}

pub fn rate_limiter_unavailable() -> ApiError {
	ApiError::new(503, "Service temporarily unavailable")
		.why("The rate limiter could not be reached, so this metered request was refused.")
		.fix("Retry in a few seconds.")
}

/// Offset pagination past [`crate::config::MAX_OFFSET`] rows.
pub fn page_too_deep(max_offset: i64) -> ApiError {
	ApiError::new(422, "Page too deep")
		.why(format!(
			"page × limit may not exceed {max_offset}; deep offsets scan every earlier row."
		))
		.fix("Pass the previous response's nextCursor as `cursor` instead of a page number.")
		.errors(vec![ApiFieldError {
			path: "/cursor".into(),
			message: format!("use cursor pagination past {max_offset} rows"),
		}])
}
