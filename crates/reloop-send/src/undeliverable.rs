//! `@reloop/db/undeliverable-recipient-domains`: recipient domains that can
//! never receive mail, so accepting a send to them only burns quota and
//! always fails downstream. Both the HTTP send API and the SMTP
//! log-incoming path reject these before any log, quota or KumoMTA work.
//!
//! RFC 2606 reserves example.com / example.org / example.net plus the
//! .test / .invalid / .example / .localhost TLDs for documentation and
//! testing. Extend with env: `UNDELIVERABLE_RECIPIENT_DOMAINS=foo.test,bar.invalid`
//! (read on every call, as in TS).

use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;

const DEFAULT_BLOCKED_RECIPIENT_DOMAINS: &[&str] =
	&["example.com", "example.org", "example.net", "example.edu"];

const DEFAULT_BLOCKED_RECIPIENT_SUFFIXES: &[&str] =
	&[".test", ".invalid", ".example", ".localhost"];

static ANGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([^<>]+)>").expect("valid regex"));
static TRAILING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[>,\s;]+$").expect("valid regex"));

fn parse_extra_domains() -> Vec<String> {
	std::env::var("UNDELIVERABLE_RECIPIENT_DOMAINS")
		.unwrap_or_default()
		.split(',')
		.map(|d| {
			let d = d.trim().to_lowercase();
			d.strip_prefix('@').map(str::to_string).unwrap_or(d)
		})
		.filter(|d| !d.is_empty())
		.collect()
}

fn blocked_domains() -> HashSet<String> {
	DEFAULT_BLOCKED_RECIPIENT_DOMAINS
		.iter()
		.map(|d| d.to_string())
		.chain(parse_extra_domains())
		.collect()
}

/// `extractRecipientDomain`: `Name <user@host>` → `host`, lowercased. Empty
/// string when unparseable.
pub fn extract_recipient_domain(email: &str) -> String {
	let bare = ANGLE
		.captures(email)
		.and_then(|c| c.get(1))
		.map_or(email, |m| m.as_str());
	let Some(at) = bare.rfind('@') else {
		return String::new();
	};
	let host = bare[at + 1..].trim().to_lowercase();
	TRAILING.replace(&host, "").into_owned()
}

/// `isUndeliverableRecipientDomain`.
pub fn is_undeliverable_recipient_domain(domain: &str) -> bool {
	let normalized = domain.trim().to_lowercase();
	if normalized.is_empty() {
		return false;
	}
	if blocked_domains().contains(&normalized) {
		return true;
	}
	DEFAULT_BLOCKED_RECIPIENT_SUFFIXES
		.iter()
		.any(|suffix| normalized.ends_with(suffix))
}

/// `findUndeliverableRecipient`: the first blocked recipient, if any.
pub fn find_undeliverable_recipient<'a>(emails: &[&'a str]) -> Option<&'a str> {
	emails
		.iter()
		.copied()
		.find(|email| is_undeliverable_recipient_domain(&extract_recipient_domain(email)))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn extracts_domains() {
		assert_eq!(extract_recipient_domain("a@Example.COM"), "example.com");
		assert_eq!(extract_recipient_domain("Name <a@b.io>"), "b.io");
		assert_eq!(extract_recipient_domain("a@b.io, "), "b.io");
		assert_eq!(extract_recipient_domain("nope"), "");
	}

	#[test]
	fn blocks_reserved_domains_and_suffixes() {
		assert!(is_undeliverable_recipient_domain("example.com"));
		assert!(is_undeliverable_recipient_domain(" EXAMPLE.org "));
		assert!(is_undeliverable_recipient_domain("foo.test"));
		assert!(is_undeliverable_recipient_domain("x.localhost"));
		assert!(!is_undeliverable_recipient_domain("mail.example.com"));
		assert!(!is_undeliverable_recipient_domain("gmail.com"));
		assert!(!is_undeliverable_recipient_domain(""));
		assert_eq!(
			find_undeliverable_recipient(&["a@gmail.com", "b@example.net"]),
			Some("b@example.net")
		);
	}
}
