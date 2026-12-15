//! The mailbox controllers' own `createError` calls, with the TS wording.
//! Shared errors (`InboxErrors`) are in `crate::errors`.

use reloop_service::ApiError;

/// `assertValidMailboxEmail`: every failure is a 400 `Invalid email address`.
pub fn invalid_email(why: impl Into<String>, fix: &str) -> ApiError {
	ApiError::new(400, "Invalid email address")
		.why(why)
		.fix(fix)
}

/// create-mailbox: the domain is not the organization's (or is deleted).
pub fn domain_not_found(domain_id: &str) -> ApiError {
	ApiError::new(400, "Domain not found")
		.why(format!(
			"No domain with id {domain_id} exists for this organization"
		))
		.fix("Select a valid domain from Domain settings")
}

/// create-mailbox: sending or receiving is off on the domain.
pub fn domain_not_ready(domain: &str, missing: &[&str]) -> ApiError {
	ApiError::new(
		400,
		"Domain must have sending and receiving enabled to create a mailbox",
	)
	.why(format!(
		"Domain {domain} is missing {}",
		missing.join(" and ")
	))
	.fix("Enable both sending and receiving in Domain settings, then try again")
}

/// create-mailbox: the address is taken (in any organization).
pub fn mailbox_exists(email: &str) -> ApiError {
	ApiError::new(409, "Mailbox already exists")
		.why(format!("A mailbox with email {email} already exists"))
		.fix("Use a different email address or delete the existing mailbox first")
}

/// create-mailbox: the insert returned no id.
pub fn create_failed() -> ApiError {
	ApiError::new(500, "Failed to create mailbox")
		.why("Database insert returned no ID")
		.fix("Please try again or contact support")
}

/// get / update / delete / selected-mailbox: not in the organization.
pub fn mailbox_not_found(id: &str) -> ApiError {
	ApiError::new(404, "Mailbox not found")
		.why(format!("Mailbox {id} was not found in your organization"))
		.fix("Verify the mailbox ID and ensure it belongs to your organization")
}
