//! This service's errors, ported from `error/contacts.error-response.ts`.
//! Clients match on the messages, so keep them stable. Exports have their
//! own in `routes/export/errors.rs`.
//!
//! Never put database error text in a response: log it and return
//! [`database`] (or `ApiError::internal`).

use reloop_service::ApiError;

const RETRY_LATER: &str = "Please try again later or contact support if the issue persists.";

// ─── Contacts ──────────────────────────────────────────────────────────

pub fn contact_already_exists() -> ApiError {
	ApiError::new(409, "Contact already exists")
		.why("A contact with this email is already registered in your organization.")
		.fix("Try updating the existing contact or use a different email address.")
}

pub fn already_suppressed() -> ApiError {
	ApiError::new(409, "Already suppressed")
		.why("This address is already on your suppression list.")
		.fix("Remove it from the suppression list first if you want to change the reason.")
}

pub fn contact_not_found() -> ApiError {
	ApiError::new(404, "Contact not found")
		.why("The requested contact was not found or you don't have permission to access it.")
		.fix("Verify the contact ID and ensure it belongs to your active organization.")
}

pub fn invalid_email(reason: Option<&str>) -> ApiError {
	ApiError::new(400, "Invalid email")
		.why(reason.unwrap_or("The provided email address is invalid or cannot be processed."))
		.fix("Ensure you are providing a valid email address.")
}

/// A failed query. Logs the cause; the response stays generic (TS H-1).
pub fn database(error: impl std::fmt::Display) -> ApiError {
	tracing::error!(error = %error, "Database operation failed");
	ApiError::new(500, "Database operation failed")
		.why("An internal error occurred. Our team has been notified.")
		.fix(RETRY_LATER)
}

pub fn create_failed(message: Option<&str>) -> ApiError {
	ApiError::new(500, message.unwrap_or("Failed to create contact"))
		.why("An unexpected error occurred while processing your request.")
		.fix(RETRY_LATER)
}

// ─── Groups ────────────────────────────────────────────────────────────

pub fn group_not_found(group_id: &str) -> ApiError {
	ApiError::new(404, "Group not found")
		.why(format!(
			"The group with ID \"{group_id}\" was not found or you don't have permission to access it."
		))
		.fix("Verify the group ID and ensure it belongs to your organization.")
}

pub fn group_already_exists(name: &str) -> ApiError {
	ApiError::new(409, "Group already exists")
		.why(format!(
			"A group with the name \"{name}\" is already registered in your organization."
		))
		.fix("Choose a different name or edit the existing group.")
}

// ─── Properties ────────────────────────────────────────────────────────

pub fn property_not_found(property_id: &str) -> ApiError {
	ApiError::new(404, "Property not found")
		.why(format!(
			"The property with ID \"{property_id}\" was not found or you don't have permission to access it."
		))
		.fix("Verify the property ID and ensure it exists in your active organization.")
}

pub fn property_already_exists(name: &str) -> ApiError {
	ApiError::new(409, "Property already exists")
		.why(format!(
			"A property with the name \"{name}\" already exists in your organization."
		))
		.fix("Use a different name or update the existing property.")
}

pub fn invalid_property_name(reason: impl Into<String>) -> ApiError {
	ApiError::new(400, "Invalid property name")
		.why(reason)
		.fix("Ensure the property name is lowercase and contains only alphanumeric characters and underscores.")
}

pub fn property_type_mismatch(name: &str, expected: &str, received: &str) -> ApiError {
	ApiError::new(400, "Property type mismatch")
		.why(format!(
			"Property '{name}' expected type '{expected}' but received '{received}'."
		))
		.fix("Provide a value matching the property's defined type.")
}

// ─── Channels and subscriptions ────────────────────────────────────────

pub fn channel_not_found(channel_id: &str) -> ApiError {
	ApiError::new(404, "Channel not found")
		.why(format!(
			"The channel with ID \"{channel_id}\" was not found or you don't have permission to access it."
		))
		.fix("Verify the channel ID and ensure it exists in your organization.")
}

pub fn channel_already_exists(name: &str) -> ApiError {
	ApiError::new(409, "Channel already exists")
		.why(format!(
			"A channel with the name \"{name}\" is already registered in your organization."
		))
		.fix("Choose a different name or edit the existing channel.")
}

pub fn subscription_not_found(subscription_id: &str) -> ApiError {
	ApiError::new(404, "Subscription not found")
		.why(format!(
			"The subscription with ID \"{subscription_id}\" was not found."
		))
		.fix("Verify the subscription ID and try again.")
}

pub fn subscription_already_exists() -> ApiError {
	ApiError::new(409, "Subscription already exists")
		.why("The contact is already subscribed to this channel.")
		.fix("Check the subscription status and try again.")
}

// ─── Restricted API keys ───────────────────────────────────────────────

/// 403 for an API key restricted to some domains or addresses on a route
/// that exposes the organization's whole audience (RUST.md security
/// checklist). Wording of the TS export check, generalized.
pub fn restricted_key(action: &str) -> ApiError {
	ApiError::new(403, format!("API key not allowed to {action}"))
		.why("This API key is restricted to specific domains or addresses, and this endpoint exposes the whole organization's audience.")
		.fix("Use an unrestricted API key or the dashboard.")
		.link("https://reloop.sh/docs/learn/api-keys")
}

// ─── Offset pagination ─────────────────────────────────────────────────

/// 422 when `page × limit` passes [`crate::validate::MAX_OFFSET`].
pub fn offset_too_deep() -> ApiError {
	ApiError::new(422, "Page is too deep")
		.why(format!(
			"Offset pagination is limited to the first {} rows.",
			crate::validate::MAX_OFFSET
		))
		.fix("Use `cursor` (from the previous page's `nextCursor`) to read further.")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn database_errors_never_leak_the_cause() {
		let error =
			database("duplicate key value violates unique constraint \"contact_unique_org_email\"");
		let body = serde_json::to_string(&*error.body).unwrap();
		assert!(!body.contains("contact_unique_org_email"), "{body}");
		assert!(body.contains("Database operation failed"));
	}
}
