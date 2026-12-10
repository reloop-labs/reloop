//! An email's lifecycle: the `email_log.status` and `email_event.type`
//! values this service writes, the order Kumo records move an email through
//! them, and the status the dashboard shows.

use std::sync::LazyLock;

/// `email_log.status` values written from Kumo records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailStatus {
	Sent,
	Delivered,
	Failed,
	Bounced,
	Spam,
}

impl EmailStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Sent => "sent",
			Self::Delivered => "delivered",
			Self::Failed => "failed",
			Self::Bounced => "bounced",
			Self::Spam => "spam",
		}
	}
}

/// `email_event.type` values written from Kumo records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventType {
	Sent,
	Delivered,
	Bounced,
	Complaint,
	Deferred,
}

impl EventType {
	/// The types that move `email_log.status`, in lifecycle order.
	pub const STATUS_CHANGING: [Self; 4] =
		[Self::Sent, Self::Delivered, Self::Bounced, Self::Complaint];

	pub fn as_str(self) -> &'static str {
		match self {
			Self::Sent => "sent",
			Self::Delivered => "delivered",
			Self::Bounced => "bounced",
			Self::Complaint => "complaint",
			Self::Deferred => "deferred",
		}
	}

	/// Position in the lifecycle (sent < delivered < bounced < complaint),
	/// which orders two records with the same timestamp. 0 for a deferral,
	/// which never changes the status.
	pub fn stage(self) -> i32 {
		match self {
			Self::Deferred => 0,
			Self::Sent => 1,
			Self::Delivered => 2,
			Self::Bounced => 3,
			Self::Complaint => 4,
		}
	}
}

/// [`EventType::stage`] of an `email_event` row's `type`, in SQL, so the
/// database orders stored records exactly as Rust orders a new one.
pub static STAGE_SQL: LazyLock<String> = LazyLock::new(|| {
	let arms: String = EventType::STATUS_CHANGING
		.iter()
		.map(|kind| format!(" WHEN '{}' THEN {}", kind.as_str(), kind.stage()))
		.collect();
	format!("(CASE type::text{arms} ELSE 0 END)")
});

/// The status shown in the email list: engagement (clicked over opened)
/// beats the stored delivery status, except for terminal failures. Opens and
/// clicks live only in `email_event`; `email_log.status` stays delivered.
pub fn display_status<'a>(status: &str, event_types: impl IntoIterator<Item = &'a str>) -> String {
	if matches!(status, "failed" | "bounced" | "spam") {
		return status.to_string();
	}
	let mut opened = false;
	for event_type in event_types {
		match event_type {
			"clicked" => return "clicked".into(),
			"opened" => opened = true,
			_ => {}
		}
	}
	if opened {
		"opened".into()
	} else {
		status.to_string()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn keeps_delivery_status_when_there_is_no_engagement() {
		assert_eq!(display_status("sent", []), "sent");
		assert_eq!(display_status("delivered", []), "delivered");
		assert_eq!(display_status("pending", ["sent"]), "pending");
	}

	#[test]
	fn prefers_clicked_over_opened_over_delivered() {
		assert_eq!(display_status("delivered", ["opened"]), "opened");
		assert_eq!(
			display_status("delivered", ["clicked", "opened"]),
			"clicked"
		);
		assert_eq!(
			display_status("delivered", ["opened", "clicked"]),
			"clicked"
		);
	}

	#[test]
	fn never_overrides_terminal_failure_with_engagement() {
		assert_eq!(display_status("failed", ["opened"]), "failed");
		assert_eq!(display_status("bounced", ["clicked"]), "bounced");
		assert_eq!(display_status("spam", ["opened"]), "spam");
	}

	#[test]
	fn stage_sql_matches_the_rust_order() {
		assert_eq!(
			*STAGE_SQL,
			"(CASE type::text WHEN 'sent' THEN 1 WHEN 'delivered' THEN 2 \
			 WHEN 'bounced' THEN 3 WHEN 'complaint' THEN 4 ELSE 0 END)"
		);
	}
}
