//! Safety nets for the automation engine (`lib/automation/limits.ts`). Graph
//! validation already refuses loops; these stop a run that slips past it (an
//! old published version, a bug) from mailing a contact without end.

use std::time::Duration;

/// Step runs one enrollment may create. A valid graph has at most 100 steps
/// on any path, so only a loop can reach this.
pub const MAX_STEPS_PER_ENROLLMENT: i64 = 250;

/// Emails one automation may send one contact within [`SEND_CAP_WINDOW`],
/// across all of the contact's runs. Windowed rather than lifetime because
/// `parallel` / `restart` re-entry legitimately sends again per event.
pub const MAX_SENDS_PER_CONTACT_PER_AUTOMATION: i64 = 50;
pub const SEND_CAP_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);

/// A step still `running` after this was orphaned by a crashed worker.
pub const STALE_RUNNING_STEP: Duration = Duration::from_secs(15 * 60);

/// A due `pending` step older than this with no job gets re-queued.
pub const DUE_STEP_GRACE: Duration = Duration::from_secs(2 * 60);

/// Upper bound on the mail call, so a step can never outlive the stale window.
pub const MAIL_SEND_TIMEOUT: Duration = Duration::from_secs(60);

/// Longest error text stored on a step run.
pub const MAX_ERROR_LEN: usize = 1000;

/// What a run shows when a step failed for a reason that isn't a [`StepError`].
pub const GENERIC_STEP_ERROR: &str = "Something went wrong on our side while running this step.";

/// Deterministic per step run, so a retried or re-run step replays the send.
pub fn send_idempotency_key(enrollment_id: &str, step_run_id: &str) -> String {
	format!("automation:{enrollment_id}:{step_run_id}")
}

/// A step failure written for the person reading the run, not a stack trace
/// (`lib/automation/step-error.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepError {
	pub message: String,
	/// Worth trying again (a temporary problem), rather than failing the run.
	pub retryable: bool,
}

impl StepError {
	pub fn retryable(message: impl Into<String>) -> Self {
		Self {
			message: message.into(),
			retryable: true,
		}
	}

	pub fn fatal(message: impl Into<String>) -> Self {
		Self {
			message: message.into(),
			retryable: false,
		}
	}
}

impl std::fmt::Display for StepError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(&self.message)
	}
}

impl std::error::Error for StepError {}

/// Cuts `message` to [`MAX_ERROR_LEN`] bytes on a char boundary.
pub fn truncate_error(message: &str) -> String {
	if message.len() <= MAX_ERROR_LEN {
		return message.to_string();
	}
	let mut end = MAX_ERROR_LEN;
	while !message.is_char_boundary(end) {
		end -= 1;
	}
	message[..end].to_string()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn idempotency_key_matches_typescript() {
		assert_eq!(
			send_idempotency_key("enr_1", "astep_1"),
			"automation:enr_1:astep_1"
		);
	}

	#[test]
	fn mail_timeout_is_inside_the_stale_window() {
		assert!(MAIL_SEND_TIMEOUT * 5 < STALE_RUNNING_STEP);
	}

	#[test]
	fn truncates_on_a_char_boundary() {
		let long = "é".repeat(MAX_ERROR_LEN);
		let cut = truncate_error(&long);
		assert!(cut.len() <= MAX_ERROR_LEN);
		assert!(cut.chars().all(|c| c == 'é'));
		assert_eq!(truncate_error("short"), "short");
	}
}
