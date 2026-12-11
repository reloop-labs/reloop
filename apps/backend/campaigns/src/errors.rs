//! This service's errors (`CampaignErrors` in the TS service). Each is an
//! `ApiError` with a fixed message and a `why` / `fix`; the dashboard shows
//! them, so keep the wording stable.

use reloop_service::ApiError;

pub fn not_found(id: &str) -> ApiError {
	ApiError::new(404, "Campaign not found")
		.why(format!("Campaign with id \"{id}\" was not found"))
		.fix("Verify the campaign ID and that it belongs to this organization.")
}

pub fn name_required() -> ApiError {
	ApiError::new(400, "Campaign name is required")
		.why("The request did not contain a valid campaign name.")
		.fix("Provide a non-empty name string in the request body.")
}

pub fn subject_required() -> ApiError {
	ApiError::new(400, "Subject is required")
		.why("Campaigns need a subject line before they can be saved.")
		.fix("Provide a non-empty subject string.")
}

pub fn from_required() -> ApiError {
	ApiError::new(400, "Sender address is required")
		.why("fromName and fromEmail are required.")
		.fix("Set a display name and a from address on a verified domain.")
}

pub fn invalid_audience(why: impl Into<String>) -> ApiError {
	ApiError::new(400, "Invalid audience")
		.why(why)
		.fix("Choose all contacts, a group, a channel, or a CSV list with at least one email.")
}

pub fn empty_audience() -> ApiError {
	ApiError::new(400, "No sendable recipients")
		.why("After suppression and unsubscribe filters, this audience has no recipients.")
		.fix("Add subscribed contacts, pick a different group or channel, or fix the CSV list.")
}

pub fn not_draft(id: &str) -> ApiError {
	ApiError::new(409, "Campaign cannot be edited")
		.why(format!("Campaign \"{id}\" has already started sending."))
		.fix("Duplicate the campaign to make a new draft.")
}

fn wrong_status(message: &str, id: &str, status: &str, fix: &str) -> ApiError {
	ApiError::new(409, message)
		.why(format!("Campaign \"{id}\" is {status}."))
		.fix(fix)
}

pub fn cannot_send(id: &str, status: &str) -> ApiError {
	wrong_status(
		"Campaign cannot be sent",
		id,
		status,
		"Only draft or scheduled campaigns can be sent.",
	)
}

pub fn cannot_schedule(id: &str, status: &str) -> ApiError {
	wrong_status(
		"Campaign cannot be scheduled",
		id,
		status,
		"Only draft or scheduled campaigns can be scheduled.",
	)
}

pub fn cannot_cancel(id: &str, status: &str) -> ApiError {
	wrong_status(
		"Campaign cannot be cancelled",
		id,
		status,
		"Only scheduled or sending campaigns can be cancelled.",
	)
}

pub fn cannot_resume(id: &str, status: &str) -> ApiError {
	wrong_status(
		"Campaign cannot be resumed",
		id,
		status,
		"Only sending campaigns can be resumed. Send a draft or scheduled campaign instead.",
	)
}

pub fn cannot_delete(id: &str, status: &str) -> ApiError {
	wrong_status(
		"Campaign cannot be deleted",
		id,
		status,
		"Only draft or cancelled campaigns can be deleted.",
	)
}

pub fn not_scheduled(id: &str, status: &str) -> ApiError {
	ApiError::new(409, "Campaign is not scheduled")
		.why(format!(
			"Campaign \"{id}\" is {status}, so there is no schedule to remove."
		))
		.fix(
			"Only scheduled campaigns can be unscheduled. Use cancel to stop a campaign that is sending.",
		)
}

pub fn invalid_schedule() -> ApiError {
	ApiError::new(400, "Invalid schedule time")
		.why("scheduledAt must be a future ISO 8601 timestamp.")
		.fix("Pick a time in the future.")
}

pub fn unverified_domain(domain: &str) -> ApiError {
	ApiError::new(400, "Sender domain is not verified")
		.why(format!("No verified sending domain matched \"{domain}\"."))
		.fix("Verify the domain in Reloop before sending from it.")
}

/// `blockedDetail` in `@reloop/db/ensure-sending-domain-verified`.
pub fn blocked_detail(domain: &str, message: Option<&str>) -> String {
	let base = format!("Email was not sent. Sending from {domain} has been blocked.");
	match message.map(str::trim).filter(|m| !m.is_empty()) {
		Some(message) => format!("{base} {message}"),
		None => base,
	}
}

pub fn domain_blocked(domain: &str, message: Option<&str>) -> ApiError {
	let detail = blocked_detail(domain, message);
	ApiError::new(403, detail.clone())
		.why(detail)
		.fix("Contact support to review the block on this domain.")
}

/// A restricted API key (api_key_scope) used a from address it doesn't cover.
pub fn from_out_of_scope(address: &str) -> ApiError {
	let why = if address.is_empty() {
		"This API key is restricted to certain domains or addresses, so a campaign it manages needs a from address inside that scope.".to_string()
	} else {
		format!(
			"This API key is restricted to certain domains or addresses, and \"{address}\" is not one of them."
		)
	};
	ApiError::new(403, "From address not allowed for this API key")
		.why(why)
		.fix(
			"Use a from address the key is scoped to, or use an API key without address restrictions.",
		)
}

pub fn state_changed(id: &str) -> ApiError {
	ApiError::new(409, "Campaign changed while processing the request")
		.why(format!(
			"Campaign \"{id}\" changed status (for example it started sending or was cancelled) before this update applied."
		))
		.fix("Fetch the campaign again and retry if the action still applies.")
}

pub fn test_failed(why: impl Into<String>) -> ApiError {
	ApiError::new(400, "Failed to send test email")
		.why(why)
		.fix("Check the from address, recipient, and that the mail service is running.")
}

pub fn template_not_found(template_id: &str) -> ApiError {
	ApiError::new(400, "Template not found")
		.why(format!(
			"Template \"{template_id}\" does not exist in this organization."
		))
		.fix("Pass the id of a template from this organization, or omit templateId.")
}

pub fn cursor_with_clicked() -> ApiError {
	ApiError::new(400, "cursor cannot be combined with this sort")
		.why("The clicked category orders recipients by click count, and cursors only page results ordered by creation time.")
		.fix("Omit cursor and use page to paginate the clicked category, or choose another category.")
}

/// Offset pagination is capped (RUST.md); deeper pages use the cursor.
pub fn page_too_deep(max_offset: i64) -> ApiError {
	ApiError::new(422, "Page too deep")
		.why(format!(
			"page × limit may not exceed {max_offset}; deep offsets scan every earlier row."
		))
		.fix("Pass the previous response's nextCursor as `cursor` instead of a page number.")
		.errors(vec![reloop_service::error::ApiFieldError {
			path: "/cursor".into(),
			message: format!("use cursor pagination past {max_offset} rows"),
		}])
}

/// The send engine is not available for this action (see `engine`).
pub fn engine_unavailable(action: &str) -> ApiError {
	ApiError::new(503, "Campaign sending is unavailable")
		.why(format!("The send engine could not {action} right now."))
		.fix("Retry in a moment. If it keeps failing, contact support@reloop.sh.")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn blocked_detail_matches_the_ts_helper() {
		assert_eq!(
			blocked_detail("acme.test", None),
			"Email was not sent. Sending from acme.test has been blocked."
		);
		assert_eq!(
			blocked_detail("acme.test", Some("  ")),
			"Email was not sent. Sending from acme.test has been blocked."
		);
		assert_eq!(
			blocked_detail("acme.test", Some(" Spam. ")),
			"Email was not sent. Sending from acme.test has been blocked. Spam."
		);
	}

	#[test]
	fn out_of_scope_names_the_address_when_there_is_one() {
		let e = from_out_of_scope("a@b.test");
		assert_eq!(e.status.as_u16(), 403);
		assert!(e.body.why.unwrap().contains("\"a@b.test\""));
		assert!(
			from_out_of_scope("")
				.body
				.why
				.unwrap()
				.contains("needs a from address")
		);
	}
}
