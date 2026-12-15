//! `@reloop/db/mailbox-provider`: the recipient domain of an address, and
//! the consumer mailbox provider it belongs to (`recipientDomain`,
//! `classifyMailboxProvider`).

use reloop_service::scope::js_trim;

const GMAIL_DOMAINS: &[&str] = &["gmail.com", "googlemail.com", "google.com"];

const MICROSOFT_DOMAINS: &[&str] = &[
	"outlook.com",
	"outlook.co.uk",
	"outlook.fr",
	"outlook.de",
	"outlook.es",
	"outlook.it",
	"outlook.jp",
	"hotmail.com",
	"hotmail.co.uk",
	"hotmail.fr",
	"hotmail.de",
	"hotmail.es",
	"hotmail.it",
	"hotmail.co.jp",
	"live.com",
	"live.co.uk",
	"live.fr",
	"live.de",
	"msn.com",
	"passport.com",
	"windowslive.com",
];

const YAHOO_DOMAINS: &[&str] = &[
	"yahoo.com",
	"yahoo.co.uk",
	"yahoo.co.jp",
	"yahoo.fr",
	"yahoo.de",
	"yahoo.es",
	"yahoo.it",
	"yahoo.ca",
	"yahoo.com.au",
	"yahoo.com.br",
	"yahoo.co.in",
	"ymail.com",
	"rocketmail.com",
	"aol.com",
	"aim.com",
	"wow.com",
	"verizon.net",
];

const APPLE_DOMAINS: &[&str] = &[
	"icloud.com",
	"me.com",
	"mac.com",
	"privaterelay.appleid.com",
];

/// `MailboxProvider` (`MAILBOX_PROVIDERS` in `schema/sending-ip.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailboxProvider {
	Gmail,
	Microsoft,
	Yahoo,
	Apple,
	Other,
}

impl MailboxProvider {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Gmail => "gmail",
			Self::Microsoft => "microsoft",
			Self::Yahoo => "yahoo",
			Self::Apple => "apple",
			Self::Other => "other",
		}
	}
}

/// `recipientDomain`: the part after the last `@` (or the whole value),
/// trimmed, lowercased, trailing dots removed; `None` without a dot.
pub fn recipient_domain(email_or_domain: &str) -> Option<String> {
	let raw = js_trim(email_or_domain).to_lowercase();
	if raw.is_empty() {
		return None;
	}
	let domain = match raw.rfind('@') {
		Some(at) => &raw[at + 1..],
		None => raw.as_str(),
	};
	let domain = domain.trim_end_matches('.');
	if domain.is_empty() || !domain.contains('.') {
		return None;
	}
	Some(domain.to_string())
}

/// `classifyMailboxProvider`: consumer domains only; everything else
/// (including Google Workspace / Microsoft 365 on custom domains) is
/// `other`.
pub fn classify_mailbox_provider(email_or_domain: &str) -> MailboxProvider {
	let Some(domain) = recipient_domain(email_or_domain) else {
		return MailboxProvider::Other;
	};
	let domain = domain.as_str();
	if GMAIL_DOMAINS.contains(&domain) {
		MailboxProvider::Gmail
	} else if MICROSOFT_DOMAINS.contains(&domain) {
		MailboxProvider::Microsoft
	} else if YAHOO_DOMAINS.contains(&domain) {
		MailboxProvider::Yahoo
	} else if APPLE_DOMAINS.contains(&domain) {
		MailboxProvider::Apple
	} else {
		MailboxProvider::Other
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn recipient_domain_matches_ts() {
		assert_eq!(
			recipient_domain(" User@Gmail.COM. "),
			Some("gmail.com".into())
		);
		assert_eq!(
			recipient_domain("a@b@example.org"),
			Some("example.org".into())
		);
		assert_eq!(recipient_domain("example.org"), Some("example.org".into()));
		assert_eq!(recipient_domain("user@localhost"), None);
		assert_eq!(recipient_domain("  "), None);
		assert_eq!(recipient_domain("user@"), None);
		assert_eq!(recipient_domain("user@..."), None);
	}

	#[test]
	fn classifies_consumer_providers() {
		assert_eq!(
			classify_mailbox_provider("a@googlemail.com"),
			MailboxProvider::Gmail
		);
		assert_eq!(
			classify_mailbox_provider("a@hotmail.co.uk"),
			MailboxProvider::Microsoft
		);
		assert_eq!(
			classify_mailbox_provider("a@aol.com"),
			MailboxProvider::Yahoo
		);
		assert_eq!(
			classify_mailbox_provider("icloud.com"),
			MailboxProvider::Apple
		);
		assert_eq!(
			classify_mailbox_provider("a@acme.com"),
			MailboxProvider::Other
		);
		assert_eq!(classify_mailbox_provider("nope"), MailboxProvider::Other);
		assert_eq!(MailboxProvider::Other.as_str(), "other");
	}
}
