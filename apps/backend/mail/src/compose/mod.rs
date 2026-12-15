//! Building and handing the message to KumoMTA.
//!
//! | Module | TypeScript original |
//! | --- | --- |
//! | [`size_gate`] | `lib/size-gate.ts` |
//! | [`attachments`] | `lib/resolve-attachments.ts` |
//! | [`email_log_attachments`] | `lib/email-log-attachments.ts` |
//! | [`log`] | `steps/step-4-create-log.ts` |
//! | [`recipient_vars`] | `lib/recipient-vars.ts` |
//! | [`template`] | `steps/step-5-resolve-template.ts` (+ `lib/html-to-text.ts` via `reloop_send::html_to_text`) |
//! | [`mime`] | `lib/kumomta-client.ts` `buildRfcMessage` (nodemailer 6.9.7 `MailComposer`, ported) |
//! | [`kumomta`] | `lib/kumomta-client.ts` `KumomtaClient` (inject, `recordRfcMessageId`) |
//! | [`sent_folder`] | `lib/kumomta-client.ts` `fileInSentFolder` (`reloop_mailstore`) |
//! | [`transmit`] | `steps/step-6-send-email.ts` (`recordTransmissionFailure`) |
//! | [`finalize`] | `steps/step-7-finalize.ts` |
//!
//! Tests ported: `size-gate.test.ts`, `resolve-attachments.test.ts`,
//! `attachment-budget.test.ts`, `upload-service-store.test.ts`,
//! `email-log-attachments.test.ts`, `recipient-vars.test.ts`,
//! `html-to-text.test.ts` (in `reloop-send`), `kumo-ambiguous-outcome.test.ts`,
//! `sent-copy.test.ts`, `sender-spoofing.test.ts` (the `buildRfcMessage` half).

pub mod attachments;
mod db;
pub mod email_log_attachments;
pub mod finalize;
pub mod kumomta;
pub mod log;
pub mod mime;
pub mod recipient_vars;
pub mod sent_folder;
pub mod size_gate;
pub mod template;
pub mod transmit;

use std::sync::LazyLock;

use regex::Regex;

use crate::js::js_trim;

static ANGLED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([^<>]+@[^<>]+)>").unwrap());
static BARE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}").unwrap());

/// The address in `value`: up to five nested `<...@...>` unwrapped, then
/// the first `local@domain.tld` match (or what is left), trimmed. Shared by
/// `toBareEmail` (kumomta-client, lowercased) and `parseFromEmail` (step 4).
pub(crate) fn extract_address(value: &str) -> String {
	let mut current = js_trim(value).to_string();
	for _ in 0..5 {
		let Some(inner) = ANGLED.captures(&current).and_then(|c| c.get(1)) else {
			break;
		};
		current = js_trim(inner.as_str()).to_string();
	}
	let matched = BARE.find(&current).map_or(current.as_str(), |m| m.as_str());
	js_trim(matched).to_string()
}

/// `toBareEmail`: KumoMTA inject recipients and the envelope sender need
/// bare addresses, not `Name <email>`.
pub(crate) fn to_bare_email(value: &str) -> String {
	extract_address(value).to_lowercase()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn bare_email_unwraps_names_and_nesting() {
		assert_eq!(to_bare_email(" Me <Me@Mine.com> "), "me@mine.com");
		assert_eq!(to_bare_email("A <B <x@y.co>>"), "x@y.co");
		assert_eq!(to_bare_email("x@y.co"), "x@y.co");
		assert_eq!(to_bare_email("not-an-address"), "not-an-address");
		assert_eq!(extract_address("Me <Me@Mine.com>"), "Me@Mine.com");
	}
}
