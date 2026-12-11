//! The deliberate errors of the CRUD routes, worded exactly as
//! `error/contacts.error-response.ts`.

use reloop_service::ApiError;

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

pub fn invalid_email(reason: &str) -> ApiError {
	ApiError::new(400, "Invalid email")
		.why(reason)
		.fix("Ensure you are providing a valid email address.")
}

/// 400 when a membership body names neither a contact nor an email.
pub fn contact_reference_missing() -> ApiError {
	invalid_email("Either 'contact_id' or 'email' must be provided")
}

/// `ContactErrors.databaseError`: details are logged, never returned.
pub fn database(error: impl std::fmt::Display) -> ApiError {
	tracing::error!(error = %error, "Contacts database operation failed");
	ApiError::new(500, "Database operation failed")
		.why("An internal error occurred. Our team has been notified.")
		.fix("Please try again later or contact support if the issue persists.")
}

pub fn create_failed(message: &str) -> ApiError {
	ApiError::new(500, message)
		.why("An unexpected error occurred while processing your request.")
		.fix("Please try again later or contact support if the issue persists.")
}

pub fn cursor_with_suppressed() -> ApiError {
	ApiError::new(400, "cursor cannot be combined with this sort")
		.why("Contacts filtered with suppressed=true are sorted by suppression time, which cursor pagination does not support.")
		.fix("Remove cursor and paginate with page, or drop suppressed to page by cursor.")
}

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

pub fn property_invalid_name(name: &str) -> ApiError {
	ApiError::new(400, "Invalid property name")
		.why(format!(
			"Invalid property name: '{name}'. Property names must be lowercase and contain only alphanumeric characters and underscores."
		))
		.fix("Ensure the property name is lowercase and contains only alphanumeric characters and underscores.")
}

pub fn property_type_mismatch(name: &str, expected: &str, received: &str) -> ApiError {
	ApiError::new(400, "Property type mismatch")
		.why(format!(
			"Property '{name}' expected type '{expected}' but received '{received}'."
		))
		.fix("Provide a value matching the property's defined type.")
}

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

pub fn subscription_already_exists() -> ApiError {
	ApiError::new(409, "Subscription already exists")
		.why("The contact is already subscribed to this channel.")
		.fix("Check the subscription status and try again.")
}

/// Unique violation (`23505`), e.g. a concurrent create of the same email.
pub fn is_unique_violation(error: &sqlx::Error) -> bool {
	error
		.as_database_error()
		.and_then(|e| e.code())
		.is_some_and(|code| code == "23505")
}
