//! This service's errors (`AutomationErrors`, `CustomEventErrors` and the
//! restricted-key 403 in the TS service). Each is an `ApiError` with the TS
//! message and `why` / `fix`; the dashboard shows them, so keep the wording.

use reloop_service::ApiError;

// ---- Access ----------------------------------------------------------------

/// `RESTRICTED_KEY_ERROR`: every workflow route refuses keys limited to
/// certain domains or addresses.
pub fn restricted_key() -> ApiError {
	ApiError::new(403, "This API key can't use automations")
		.why("The key is restricted to certain sending domains or addresses. Automations and events send from, and read, every domain in the organization, so they need an unrestricted key.")
		.fix("Use an API key without domain or address restrictions, or manage automations from the dashboard.")
		.link("https://reloop.sh/docs/api-keys")
}

/// `page × limit` past the offset window.
pub fn page_too_deep(max_offset: i64, cursor: bool) -> ApiError {
	let fix = if cursor {
		"Use `cursor` with the previous response's `nextCursor` to page further."
	} else {
		"Narrow the request; a page can start at most this far in."
	};
	ApiError::new(422, "Page too deep")
		.why(format!(
			"Offset pagination stops at {max_offset} items (page × limit)."
		))
		.fix(fix)
}

// ---- Automations --------------------------------------------------------------

pub fn automation_not_found(id: &str) -> ApiError {
	ApiError::new(404, "Automation not found")
		.why(format!(
			"No automation with ID \"{id}\" exists for your organization."
		))
		.fix("Verify the ID and ensure it belongs to your active organization.")
}

pub fn create_failed() -> ApiError {
	ApiError::new(500, "Failed to create automation")
		.why("An unexpected error occurred while creating the automation.")
		.fix("Please try again later or contact support.")
}

pub fn update_failed(id: &str) -> ApiError {
	ApiError::new(500, "Failed to update automation")
		.why(format!(
			"An unexpected error occurred while updating automation \"{id}\"."
		))
		.fix("Please try again later or contact support.")
}

pub fn delete_failed(id: &str) -> ApiError {
	ApiError::new(500, "Failed to delete automation")
		.why(format!(
			"An unexpected error occurred while deleting automation \"{id}\"."
		))
		.fix("Please try again later or contact support.")
}

pub fn invalid_graph(errors: &[String]) -> ApiError {
	ApiError::new(400, "Invalid workflow graph")
		.why(errors.join(" "))
		.fix("Fix the validation issues and try again.")
}

pub fn cannot_activate(why: impl Into<String>) -> ApiError {
	ApiError::new(400, "Cannot activate automation")
		.why(why)
		.fix("Complete the workflow configuration before activating.")
}

pub fn not_active() -> ApiError {
	ApiError::new(400, "Automation is not active")
		.why("Only an active automation can enroll contacts.")
		.fix("Activate the workflow, then enroll the contact.")
}

pub fn automation_contact_required() -> ApiError {
	ApiError::new(400, "Contact required")
		.why("Provide contactId or email so the automation can enroll a contact.")
		.fix("Pass contactId or email in the request body.")
}

pub fn automation_contact_not_found() -> ApiError {
	ApiError::new(404, "Contact not found")
		.why("No matching contact was found for this organization.")
		.fix("Create the contact first or pass a valid contactId/email.")
}

pub fn contact_not_sendable(status: &str) -> ApiError {
	ApiError::new(400, "Contact cannot receive email")
		.why(format!("This contact is {status} and cannot be enrolled."))
		.fix("Use a subscribed contact.")
}

pub fn already_enrolled(enrollment_id: &str) -> ApiError {
	ApiError::new(409, "Contact already enrolled")
		.why(format!("This contact already went through this automation ({enrollment_id}). Re-entry is off, so each contact goes through it once."))
		.fix("Set reentry to \"restart\" or \"parallel\" to let contacts start it again, or pick a different contact.")
}

pub fn cannot_enroll(why: impl Into<String>) -> ApiError {
	ApiError::new(400, "Cannot enroll contact")
		.why(why)
		.fix("Fix the workflow (trigger connected to at least one step) and try again.")
}

pub fn enrollment_not_found(id: &str) -> ApiError {
	ApiError::new(404, "Enrollment not found")
		.why(format!(
			"No enrollment with ID \"{id}\" exists for this automation."
		))
		.fix("Verify the enrollment ID.")
}

/// Two activations raced for the same version number; the other one won.
pub fn activation_conflict(id: &str) -> ApiError {
	ApiError::new(409, "Automation is being activated")
		.why(format!(
			"Automation \"{id}\" was activated by another request at the same time."
		))
		.fix("Retry the request.")
}

// ---- Custom events ----------------------------------------------------------

pub fn event_not_found(id_or_key: &str) -> ApiError {
	ApiError::new(404, "Event not found")
		.why(format!(
			"No custom event \"{id_or_key}\" exists for your organization."
		))
		.fix("Create the event first, or verify the key / ID.")
}

pub fn key_exists(key: &str) -> ApiError {
	ApiError::new(409, "Event key already exists")
		.why(format!(
			"An event with key \"{key}\" already exists in this organization."
		))
		.fix("Use a different key or update the existing event.")
}

pub fn invalid_key(key: &str) -> ApiError {
	ApiError::new(400, "Invalid event key")
		.why(format!("The key \"{key}\" is not valid."))
		.fix("Use lowercase letters, numbers, dots, underscores, or hyphens (e.g. trigger.signed_up). Keys must start with trigger.")
}

pub fn invalid_properties(why: impl Into<String>) -> ApiError {
	ApiError::new(400, "Invalid event properties")
		.why(why)
		.fix("Fix property names/types and try again.")
}

pub fn event_create_failed() -> ApiError {
	ApiError::new(500, "Failed to create event")
		.why("An unexpected error occurred while creating the event.")
		.fix("Please try again later.")
}

pub fn event_update_failed() -> ApiError {
	ApiError::new(500, "Failed to update event")
		.why("An unexpected error occurred while updating the event.")
		.fix("Please try again later.")
}

pub fn event_contact_required() -> ApiError {
	ApiError::new(400, "Contact required")
		.why("Provide contactId or email so the automation can enroll a contact.")
		.fix("Pass contactId or email in the track body.")
}

pub fn event_contact_not_found() -> ApiError {
	ApiError::new(404, "Contact not found")
		.why("No matching contact was found for this organization.")
		.fix("Pass a valid contactId, or send email to create the contact.")
}
