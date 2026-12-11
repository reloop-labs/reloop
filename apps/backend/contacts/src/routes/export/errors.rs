//! The export endpoints' errors, worded as the TS service's.

use reloop_service::ApiError;

use crate::export::query::MAX_ROWS;

/// `ContactErrors.databaseError`: details are logged, never returned.
pub fn database(error: impl std::fmt::Display) -> ApiError {
	tracing::error!(error = %error, "contacts export database error");
	ApiError::new(500, "Database operation failed")
		.why("An internal error occurred. Our team has been notified.")
		.fix("Please try again later or contact support if the issue persists.")
}

pub fn restricted_key() -> ApiError {
	ApiError::new(403, "API key not allowed to export contacts")
		.why("This API key is restricted to specific domains or addresses, and contact exports contain the whole organization's audience.")
		.fix("Use an unrestricted API key or export from the dashboard.")
		.link("https://reloop.sh/docs/learn/api-keys")
}

pub fn nothing_to_export() -> ApiError {
	ApiError::new(404, "No contacts to export")
		.why("No contacts match the current filters.")
		.fix("Adjust filters or add contacts before exporting.")
}

pub fn too_large(total: i64) -> ApiError {
	ApiError::new(413, "Export too large")
		.why(format!(
			"Matched {} contacts, limit is {}.",
			super::thousands(total),
			super::thousands(MAX_ROWS)
		))
		.fix("Narrow filters (status, channel, group, search) and export in smaller batches.")
}

pub fn stream_in_progress() -> ApiError {
	ApiError::new(429, "Export already in progress")
		.why("Another contacts export is running for this organization.")
		.fix("Wait for it to finish before starting a new export.")
}

pub fn email_in_progress() -> ApiError {
	ApiError::new(429, "Export email already in progress")
		.why("Another emailed export is being generated for this organization.")
		.fix("Wait for its email to arrive before requesting another.")
}

pub fn no_recipient() -> ApiError {
	ApiError::new(400, "Cannot determine recipient")
		.why("No email address is associated with the requesting user.")
		.fix("Ensure your account has a verified email, then retry.")
}

pub fn export_not_found(export_id: &str) -> ApiError {
	ApiError::new(404, "Export not found")
		.why(format!(
			"No export job with ID \"{export_id}\" exists for your organization. Jobs are kept for 7 days."
		))
		.fix("Use the exportId returned by Email Contacts Export, or request a new export.")
}

pub fn missing_token() -> ApiError {
	ApiError::new(400, "Missing download token")
		.why("The download link must include a token query parameter.")
		.fix("Use the full link from the export email, or request a fresh export.")
}

pub fn link_invalid() -> ApiError {
	ApiError::new(410, "Download link expired or invalid")
		.why("The signature did not verify, or the 7-day validity window has passed.")
		.fix("Request a fresh export from the contacts page to get a new link.")
}

pub fn login_required() -> ApiError {
	ApiError::new(401, "Authentication required")
		.why("Contact exports can only be downloaded by signed-in members of the organization that created them.")
		.fix("Sign in to Reloop as a member of that organization and open the link again.")
}

pub fn download_forbidden() -> ApiError {
	ApiError::new(403, "Not allowed to download this export")
		.why("This export belongs to an organization you are not a member of, or the API key is restricted to specific domains.")
		.fix("Sign in with an account in that organization, use an unrestricted API key, or ask one of its members to export the contacts.")
}

pub fn file_gone() -> ApiError {
	ApiError::new(410, "Export file no longer available")
		.why("The file has expired and been cleaned up, or was never generated.")
		.fix("Request a fresh export from the contacts page.")
}

/// 422 for a filter longer than the column it searches.
pub fn filter_too_long(on: &str, paths: &[&str]) -> ApiError {
	ApiError::validation(
		on,
		paths
			.iter()
			.map(|path| reloop_service::error::ApiFieldError {
				path: (*path).to_string(),
				message: format!(
					"Expected string length less or equal to {}",
					crate::export::query::MAX_FILTER_LEN
				),
			})
			.collect(),
	)
}
