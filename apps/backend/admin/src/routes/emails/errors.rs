//! Errors only the emails routes return (TS wording).

use reloop_service::ApiError;

pub fn email_not_found(email_id: &str) -> ApiError {
	ApiError::new(404, "Email not found")
		.why(format!("No email log with id {email_id}"))
		.fix("Check the email id and try again")
}

pub fn attachment_not_found(email_id: &str, attachment_id: &str) -> ApiError {
	ApiError::new(404, "Attachment not found")
		.why(format!(
			"No attachment with id {attachment_id} on email {email_id}"
		))
		.fix("Refresh the email detail and try again")
}

pub fn raw_message_missing(email_id: &str) -> ApiError {
	ApiError::new(404, "Attachment content unavailable")
		.why(format!(
			"Raw MIME is not stored for email {email_id}, so the file bytes cannot be reconstructed"
		))
		.fix("Download the file from the original upload source instead")
}

pub fn attachment_not_in_mime(email_id: &str, filename: &str) -> ApiError {
	ApiError::new(404, "Attachment content unavailable")
		.why(format!(
			"File '{filename}' was not found in the stored MIME for email {email_id}"
		))
		.fix("The stored message may be truncated; check the Raw tab")
}

pub fn too_many_excluded_organizations(max: usize) -> ApiError {
	ApiError::new(400, "Too many excluded organizations")
		.why(format!(
			"excludeOrganizationId lists more than {max} organizations"
		))
		.fix(format!(
			"Pass at most {max} comma-separated organization IDs"
		))
}

pub fn too_many_email_tabs(max: i64) -> ApiError {
	ApiError::new(409, "Too many email tabs")
		.why(format!(
			"The Emails page already has {max} organization tabs"
		))
		.fix("Move an organization back to All emails first")
}
