//! Errors shared by several route groups: `lib/errors.ts` (`InboxErrors`;
//! `AuthErrors`, `mailboxNotFound` and `databaseError` had no caller). Errors only one group returns (the controllers'
//! `createError` calls) live in that group's folder,
//! `routes/<group>/errors.rs`, with the TS wording.
//!
//! Every error is `ApiError::new(status, message).why(..).fix(..)`;
//! `apiErrorsPlugin` adds `code` and the default `link`, as `ApiError` does.
//! Unexpected failures (SQL, Redis, NATS) go through `ApiError::internal(e)`,
//! which logs the cause and answers a generic 500 (the TS service let them
//! reach `apiErrorsPlugin`, which did the same).

use reloop_service::ApiError;

/// The controllers' own "Mailbox not found" for a mailbox id outside the
/// organization (drafts `assertMailbox`, create-label, deferred send). Not
/// `InboxErrors.mailboxNotFound`, which had different wording and no caller.
pub fn mailbox_not_found(mailbox_id: &str) -> ApiError {
	ApiError::new(404, "Mailbox not found")
		.why(format!("Mailbox {mailbox_id} was not found"))
		.fix("Verify the mailbox ID")
}

/// `InboxErrors.messageNotFound`.
pub fn message_not_found(message_id: &str) -> ApiError {
	ApiError::new(404, "Message not found")
		.why(format!("The message with ID {message_id} was not found"))
		.fix("Verify the message ID and ensure it belongs to your organization")
}

/// `InboxErrors.threadNotFound`.
pub fn thread_not_found(thread_id: &str) -> ApiError {
	ApiError::new(404, "Thread not found")
		.why(format!("The thread with ID {thread_id} was not found"))
		.fix("Verify the thread ID and ensure it belongs to your organization")
}

/// `InboxErrors.mailstoreUnavailable`: Dovecot did not answer. The detail
/// is logged by the caller, never returned.
pub fn mailstore_unavailable(why: &str) -> ApiError {
	ApiError::new(503, "Mail store unavailable")
		.why(why)
		.fix("Retry in a few seconds; mailbox contents are not affected")
}

/// `InboxErrors.inboxLimitReached`.
pub fn inbox_limit_reached(used: i64, limit: i64) -> ApiError {
	let plural = if limit == 1 { "" } else { "es" };
	ApiError::new(402, "Inbox limit reached")
		.why(format!(
			"Your plan allows {limit} agent inbox{plural} and you already have {used}."
		))
		.fix("Delete an existing inbox or upgrade your plan to add more.")
}

/// `InboxErrors.apiKeyMailboxNotAllowed`.
pub fn api_key_mailbox_not_allowed(target: &str) -> ApiError {
	ApiError::new(403, "API key is not allowed to access this mailbox")
		.why(format!(
			"This API key is restricted to specific domains or addresses, and {target} is not one of them"
		))
		.fix("Use a mailbox the key allows, or use a key with access to this domain or address")
		.link("https://reloop.sh/docs/learn/api-keys")
}

/// drizzle's `update(...).set({})`: a PATCH with none of the optional
/// fields throws "No values to set" before reaching the database (the
/// `$onUpdate` timestamp is only added to a non-empty set), which
/// `apiErrorsPlugin` turned into a 500. Label, note and draft updates keep
/// that answer.
pub fn no_values_to_set() -> ApiError {
	ApiError::internal("No values to set")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn an_empty_update_is_the_generic_500() {
		let error = no_values_to_set();
		assert_eq!(error.status.as_u16(), 500);
		assert_eq!(error.body.message, "Internal server error");
	}

	/// `test/inbox-quota.test.ts`: "returns 402 with used vs plan cap".
	#[test]
	fn inbox_limit_reached_names_used_and_cap() {
		let error = inbox_limit_reached(1, 1);
		assert_eq!(error.status.as_u16(), 402);
		assert_eq!(error.body.message, "Inbox limit reached");
		assert_eq!(
			error.body.why.as_deref(),
			Some("Your plan allows 1 agent inbox and you already have 1.")
		);
		assert_eq!(
			error.body.fix.as_deref(),
			Some("Delete an existing inbox or upgrade your plan to add more.")
		);
		assert_eq!(
			inbox_limit_reached(5, 5).body.why.as_deref(),
			Some("Your plan allows 5 agent inboxes and you already have 5.")
		);
	}

	#[test]
	fn mailbox_not_allowed_links_the_api_key_docs() {
		let error = api_key_mailbox_not_allowed("mailbox mbx_1");
		assert_eq!(error.status.as_u16(), 403);
		assert_eq!(error.body.code, "forbidden");
		assert_eq!(error.body.link, "https://reloop.sh/docs/learn/api-keys");
		assert!(error.body.why.as_deref().unwrap().contains("mailbox mbx_1"));
	}
}
