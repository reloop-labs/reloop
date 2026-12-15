//! The sending-ips errors (`assignError`, `createSendingIpError` and the
//! update errors), with the TS wording.

use reloop_service::{ApiError, error::ApiFieldError};

use super::warmup::AssignRefusal;

pub fn ip_not_found(sending_ip_id: &str) -> ApiError {
	ApiError::new(404, "Sending IP not found")
		.why(format!("No sending IP with id {sending_ip_id}"))
		.fix("Register the IP first")
}

pub fn not_assigned(sending_ip_id: &str) -> ApiError {
	ApiError::new(409, "IP is not assigned")
		.why(format!(
			"Sending IP {sending_ip_id} has no active organization assignment"
		))
		.fix("Assign the IP to an organization first")
}

pub fn invalid_action() -> ApiError {
	ApiError::new(409, "Warmup action is not valid in the current state")
		.why("Pause, resume, complete, and restart only apply to an in-progress assignment")
		.fix("Reload the IP and choose an action that matches its warmup status")
}

pub fn assign_refused(
	refusal: AssignRefusal,
	sending_ip_id: &str,
	organization_id: &str,
) -> ApiError {
	match refusal {
		AssignRefusal::IpNotFound => ip_not_found(sending_ip_id),
		AssignRefusal::OrgNotFound => crate::errors::organization_not_found(organization_id),
		AssignRefusal::NotDedicated => ApiError::new(400, "IP is not dedicated")
			.why("Shared pool IPs cannot be assigned to a single organization")
			.fix("Register a dedicated IP, or leave this address in the shared pool"),
		AssignRefusal::NotActive => ApiError::new(409, "IP is not active")
			.why("Disabled or retired IPs cannot be assigned")
			.fix("Set the IP status to active first"),
		AssignRefusal::AlreadyAssigned => ApiError::new(409, "IP is already assigned")
			.why(format!(
				"Sending IP {sending_ip_id} already has an active organization assignment"
			))
			.fix("Unassign it before assigning it to another organization"),
		AssignRefusal::Entitlement => ApiError::new(403, "Dedicated IP entitlement exhausted")
			.why("This organization already has as many dedicated IPs as its plan allows")
			.fix("Raise dedicatedIpCount on the organization plan, then assign"),
	}
}

pub fn invalid_address(address: &str) -> ApiError {
	ApiError::new(400, "Invalid IP address")
		.why(format!("{address} is not a valid IPv4 or IPv6 address"))
		.fix("Provide a public sending IPv4 or IPv6 address")
}

pub fn invalid_hostname() -> ApiError {
	ApiError::new(400, "Invalid hostname")
		.why("Hostname must be a DNS name used for PTR/EHLO")
		.fix("Use a hostname like mta1.reloop.sh")
}

pub fn duplicate_address(address: &str) -> ApiError {
	ApiError::new(409, "IP already registered")
		.why(format!(
			"Address {address} is already in the sending IP inventory"
		))
		.fix("Update the existing IP instead of creating a duplicate")
}

pub fn assigned() -> ApiError {
	ApiError::new(409, "IP is assigned")
		.why("An assigned dedicated IP cannot change kind, or be disabled or retired")
		.fix("Unassign the IP from its organization first")
}

pub fn no_owner(organization_id: &str) -> ApiError {
	ApiError::new(404, "Organization has no owner")
		.why(format!("No member with role owner in {organization_id}"))
		.fix("Assign an owner to the organization first")
}

/// A TypeBox `minLength` / `maxLength` failure (422).
pub fn length(path: &str, max: usize) -> ApiError {
	ApiError::validation(
		"request body",
		vec![ApiFieldError {
			path: path.into(),
			message: format!("must be between 1 and {max} characters"),
		}],
	)
}
