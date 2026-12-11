//! Consent and suppression state that must survive a contact being deleted
//! and created again (`utils/consent.ts`). Unsubscribes, manual blocks and
//! system suppressions (bounces, complaints, full mailboxes) are legal and
//! deliverability records: deleting a contact and re-adding it must not turn
//! them back into "subscribed".

pub const STATUSES: [&str; 3] = ["subscribed", "unsubscribed", "blocked"];

/// Higher is more restrictive.
fn restrictiveness(status: &str) -> u8 {
	match status {
		"subscribed" => 0,
		"unsubscribed" => 1,
		_ => 2,
	}
}

pub fn most_restrictive<'s>(a: &'s str, b: &'s str) -> &'s str {
	if restrictiveness(a) >= restrictiveness(b) {
		a
	} else {
		b
	}
}

/// Status for a create that restores a soft-deleted (tombstoned) contact.
/// The request may make the contact more restrictive but never less: going
/// back to "subscribed" is an explicit PATCH status=subscribed, which also
/// records the org's `unsuppressedAt` override.
pub fn restored_status(
	previous_status: &str,
	previous_suppression_reason: Option<&str>,
	requested: Option<&str>,
) -> String {
	// A system suppression always means blocked, whatever the stored status.
	let floor = if previous_suppression_reason.is_some() {
		"blocked"
	} else {
		previous_status
	};
	most_restrictive(floor, requested.unwrap_or("subscribed")).to_string()
}

/// Whether deleting this contact must keep a tombstone row instead of
/// removing it. Mail's suppression check ignores `deleted_at`, so a
/// soft-deleted blocked row keeps suppressing, and a later create restores
/// the row (and its state) instead of inserting a fresh "subscribed" one.
pub fn must_keep_tombstone(
	status: &str,
	suppression_reason: Option<&str>,
	has_unenrolled_channel: bool,
) -> bool {
	status != "subscribed" || suppression_reason.is_some() || has_unenrolled_channel
}

/// `getSuppressionSource`: only the system sets `suppressionReason`; a
/// blocked contact without one was suppressed by a person.
pub fn suppression_source(status: &str, suppression_reason: Option<&str>) -> Option<&'static str> {
	if suppression_reason.is_some_and(|r| !r.is_empty()) {
		Some("system")
	} else if status == "blocked" {
		Some("manual")
	} else {
		None
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn restore_never_relaxes_consent() {
		assert_eq!(restored_status("unsubscribed", None, None), "unsubscribed");
		assert_eq!(
			restored_status("unsubscribed", None, Some("subscribed")),
			"unsubscribed"
		);
		assert_eq!(
			restored_status("unsubscribed", None, Some("blocked")),
			"blocked"
		);
		assert_eq!(
			restored_status("blocked", None, Some("unsubscribed")),
			"blocked"
		);
		assert_eq!(
			restored_status("subscribed", Some("hard_bounce"), None),
			"blocked"
		);
		assert_eq!(restored_status("subscribed", None, None), "subscribed");
		assert_eq!(
			restored_status("subscribed", None, Some("unsubscribed")),
			"unsubscribed"
		);
	}

	#[test]
	fn tombstones_keep_opt_outs_and_suppressions() {
		assert!(!must_keep_tombstone("subscribed", None, false));
		assert!(must_keep_tombstone("subscribed", None, true));
		assert!(must_keep_tombstone("unsubscribed", None, false));
		assert!(must_keep_tombstone("blocked", None, false));
		assert!(must_keep_tombstone(
			"subscribed",
			Some("spam_complaint"),
			false
		));
	}

	#[test]
	fn suppression_sources() {
		assert_eq!(
			suppression_source("subscribed", Some("hard_bounce")),
			Some("system")
		);
		assert_eq!(suppression_source("blocked", None), Some("manual"));
		assert_eq!(suppression_source("unsubscribed", None), None);
	}
}
