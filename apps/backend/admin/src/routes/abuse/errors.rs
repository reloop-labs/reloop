//! Errors only the abuse routes return.

use reloop_service::ApiError;

pub fn already_restricted(organization_id: &str) -> ApiError {
	ApiError::new(409, "Organization is already restricted")
		.why(format!(
			"Organization {organization_id} is already restricted"
		))
		.fix("Lift the current restriction first if you need to change it")
}

pub fn organization_deleted(organization_id: &str) -> ApiError {
	ApiError::new(409, "Organization is deleted")
		.why(format!("Organization {organization_id} is deleted"))
		.fix("Deleted organizations cannot be restricted")
}

pub fn not_restricted(organization_id: &str) -> ApiError {
	ApiError::new(409, "Organization is not restricted")
		.why(format!(
			"Organization {organization_id} is neither restricted nor suspended"
		))
		.fix("Nothing to lift; check the organization id")
}

pub fn event_not_found(event_id: &str) -> ApiError {
	ApiError::new(404, "Abuse event not found")
		.why(format!("No abuse event with id {event_id}"))
		.fix("Check the event id and try again")
}

pub fn event_not_open(event_id: &str, status: &str) -> ApiError {
	ApiError::new(409, "Abuse event is already reviewed")
		.why(format!("Abuse event {event_id} is {status}"))
		.fix("Only open events can be dismissed")
}
