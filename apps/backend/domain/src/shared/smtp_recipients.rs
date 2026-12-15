//! A port of `@reloop/db/smtp-recipients` (`bareEmail`, `uniqueBareEmails`).

use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;

static ANGLED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([^<>]+@[^<>]+)>").unwrap());
static ADDRESS: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}").unwrap());

/// `bareEmail`: strip the RFC 5322 display name (`"Name <email>"` →
/// `email`), lowercased; empty when there is no address.
pub fn bare_email(raw: &str) -> String {
	let source = ANGLED
		.captures(raw)
		.and_then(|c| c.get(1))
		.map_or(raw, |m| m.as_str());
	ADDRESS
		.find(source)
		.map(|m| m.as_str().trim().to_lowercase())
		.unwrap_or_default()
}

/// `uniqueBareEmails`: split To/Cc/Bcc header blobs and envelope address
/// lists (on `,` and `;`) into unique recipients, in first-seen order.
pub fn unique_bare_emails<S: AsRef<str>>(raw: &[S]) -> Vec<String> {
	let mut seen = HashSet::new();
	let mut emails = Vec::new();
	for item in raw {
		for part in item.as_ref().split([',', ';']) {
			let email = bare_email(part);
			if email.is_empty() || !seen.insert(email.clone()) {
				continue;
			}
			emails.push(email);
		}
	}
	emails
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn bare_and_unique() {
		assert_eq!(bare_email("Jane <Jane@Example.com>"), "jane@example.com");
		assert_eq!(bare_email("x@y.io"), "x@y.io");
		assert_eq!(bare_email("nobody"), "");
		assert_eq!(
			unique_bare_emails(&["a@x.com, B <b@x.com>; a@x.com", "c@x.com"]),
			["a@x.com", "b@x.com", "c@x.com"]
		);
	}
}
