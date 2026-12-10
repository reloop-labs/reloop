//! This service's errors. Each is an `ApiError` with a fixed message and a
//! `why` / `fix` for the caller; clients match on these messages, so keep
//! them stable.

use reloop_service::ApiError;

pub fn not_found(api_key_id: &str) -> ApiError {
	ApiError::new(404, "API key not found")
		.why(format!(
			"No API key with ID \"{api_key_id}\" exists for your organization."
		))
		.fix("Verify the API key ID and ensure it belongs to your active organization.")
}

fn failed(message: &str, why: String) -> ApiError {
	ApiError::new(500, message)
		.why(why)
		.fix("Please try again later or contact support if the issue persists.")
}

pub fn create_failed() -> ApiError {
	failed(
		"Failed to create API key",
		"An unexpected error occurred while inserting the API key into the database.".into(),
	)
}

pub fn delete_failed(api_key_id: &str) -> ApiError {
	failed(
		"Failed to delete API key",
		format!("An unexpected error occurred while deleting the API key \"{api_key_id}\"."),
	)
}

pub fn rotate_failed(api_key_id: &str) -> ApiError {
	failed(
		"Failed to rotate API key",
		format!("An unexpected error occurred while rotating the API key \"{api_key_id}\"."),
	)
}

pub fn enable_failed(api_key_id: &str) -> ApiError {
	failed(
		"Failed to enable API key",
		format!("An unexpected error occurred while enabling the API key \"{api_key_id}\"."),
	)
}

pub fn disable_failed(api_key_id: &str) -> ApiError {
	failed(
		"Failed to disable API key",
		format!("An unexpected error occurred while disabling the API key \"{api_key_id}\"."),
	)
}

/// What a revoking operation did before the cache could not be cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revoked {
	Disabled,
	Deleted,
	Rotated,
}

/// 503 after a committed revoke whose credential cache entry could not be
/// cleared: the old secret may still authenticate until it is.
pub fn credential_cache_revoke(action: Revoked) -> ApiError {
	let (done, retry) = match action {
		Revoked::Disabled => ("disabled", "disable"),
		Revoked::Deleted => ("deleted", "delete"),
		Revoked::Rotated => ("rotated", "rotate"),
	};
	ApiError::new(503, "Failed to revoke API key credential cache")
		.why(format!(
			"The API key was {done} in the database but its auth cache entry could not be cleared."
		))
		.fix(format!(
			"Retry the {retry} operation. If the problem persists, contact support."
		))
}

pub fn cannot_manage_api_keys() -> ApiError {
	ApiError::new(403, "This API key cannot manage API keys")
		.why("API keys with access restrictions cannot create, view or change API keys")
		.fix("Use an unrestricted API key or the dashboard")
}

pub fn invalid_scope(why: impl Into<String>) -> ApiError {
	ApiError::new(400, "Invalid API key access restrictions")
		.why(why)
		.fix("Pick domains from your organization, and addresses on those domains")
}

pub fn nothing_to_update() -> ApiError {
	ApiError::new(400, "Nothing to update")
		.why("The request had neither a name nor access restrictions")
		.fix("Send `name`, `scope`, or both")
}

pub fn cursor_with_custom_sort() -> ApiError {
	ApiError::new(400, "cursor cannot be combined with this sort")
		.why("Cursor pagination only works with the default sort (createdAt:desc).")
		.fix(
			"Omit sort (or use sort=createdAt:desc) when passing cursor, or paginate this sort with page.",
		)
}
