//! Errors only the health check returns (`email-health-check.controllers.ts`,
//! `csv-parser.ts`). Clients match on the messages; keep them stable.

use reloop_service::ApiError;

use crate::config::limits::{MAX_BATCH_ADDRESSES, MAX_BATCH_JOBS_PER_IP_PER_HOUR};

pub fn batch_rate_limited() -> ApiError {
	ApiError::new(429, "Batch rate limit exceeded")
		.why(format!(
			"This endpoint allows {MAX_BATCH_JOBS_PER_IP_PER_HOUR} batch checks per hour from one IP."
		))
		.fix("Wait before submitting another batch file or verify addresses individually.")
}

pub fn missing_emails_or_file() -> ApiError {
	ApiError::new(400, "Missing emails or file")
		.why("Request must include either an 'emails' array or a CSV 'file'.")
		.fix("Provide an array of email strings or upload a .csv / .txt file.")
}

pub fn empty_file() -> ApiError {
	ApiError::new(400, "Empty file")
		.why("The uploaded file contains no content or email addresses.")
		.fix("Upload a valid CSV or TXT file containing at least one email address.")
}

pub fn empty_rows() -> ApiError {
	ApiError::new(400, "Empty file")
		.why("The uploaded file contains no valid rows.")
		.fix("Upload a file with email addresses.")
}

pub fn no_addresses_in_file() -> ApiError {
	ApiError::new(400, "No email addresses found")
		.why("Could not extract any email addresses from the uploaded file.")
		.fix(
			"Ensure the file contains email addresses in the first column or under an 'email' header.",
		)
}

/// More than 1,000 rows, counted before de-duplicating (the TS service
/// de-duplicated first, so a huge file was fully parsed before the cap).
pub fn too_many_rows() -> ApiError {
	ApiError::new(400, "Too many email addresses")
		.why(format!(
			"Batch limit is {MAX_BATCH_ADDRESSES} email addresses. The file has more than {MAX_BATCH_ADDRESSES} rows."
		))
		.fix(format!(
			"Trim the file to {MAX_BATCH_ADDRESSES} addresses or fewer."
		))
}

pub fn invalid_email_list() -> ApiError {
	ApiError::new(400, "Invalid email list")
		.why("The request body must include a non-empty array of email strings.")
		.fix("Provide an array of email addresses in the 'emails' field.")
}

pub fn no_valid_addresses() -> ApiError {
	ApiError::new(400, "No valid email addresses provided")
		.why("All elements in the 'emails' array were empty or non-string.")
		.fix("Provide at least one non-empty email address string.")
}

pub fn job_not_found() -> ApiError {
	ApiError::new(404, "Job not found")
		.why("The batch job token does not exist or has expired (1-hour retention).")
		.fix("Submit a new batch request to evaluate your list.")
}

/// The job record could not be written, so the token would never resolve.
pub fn job_store_failed() -> ApiError {
	ApiError::new(503, "Batch checks are unavailable")
		.why("The batch job could not be stored, so its results could not be polled.")
		.fix("Try again in a minute.")
}
