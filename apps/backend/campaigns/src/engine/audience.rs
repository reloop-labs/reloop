//! Pure audience rules (`lib/campaign/audience.ts`).

use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;

/// `campaign_skip_reason` values the send loop writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
	Unsubscribed,
	Blocked,
	Suppressed,
}

impl SkipReason {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Unsubscribed => "unsubscribed",
			Self::Blocked => "blocked",
			Self::Suppressed => "suppressed",
		}
	}
}

/// The contact columns the audience rules look at.
#[derive(Debug, Clone, Default)]
pub struct ContactState {
	/// `contact_status`: subscribed, unsubscribed or blocked.
	pub status: String,
	pub suppression_reason: Option<String>,
	pub deleted: bool,
}

/// `skipReasonForContact`.
pub fn skip_reason_for_contact(contact: &ContactState) -> Option<SkipReason> {
	if contact.deleted || contact.status == "unsubscribed" {
		return Some(SkipReason::Unsubscribed);
	}
	if contact.status == "blocked" {
		return Some(SkipReason::Blocked);
	}
	if contact.suppression_reason.is_some() {
		return Some(SkipReason::Suppressed);
	}
	if contact.status != "subscribed" {
		return Some(SkipReason::Unsubscribed);
	}
	None
}

/// `excludeFromCampaignSnapshot`: marketing unsubscribes stay off the
/// snapshot. Blocked and auto-suppressed addresses are still snapshotted so
/// the send can skip them and the UI can list them.
pub fn exclude_from_snapshot(contact: &ContactState) -> bool {
	skip_reason_for_contact(contact) == Some(SkipReason::Unsubscribed)
}

/// `normalizeCsvEmails`: trims, lowercases, drops junk and duplicates,
/// keeping first-seen order.
pub fn normalize_csv_emails<'a>(emails: impl IntoIterator<Item = &'a str>) -> Vec<String> {
	let mut seen = HashSet::new();
	let mut out = Vec::new();
	for raw in emails {
		let email = raw.trim().to_lowercase();
		if email.is_empty() || !email.contains('@') {
			continue;
		}
		if seen.insert(email.clone()) {
			out.push(email);
		}
	}
	out
}

static STYLE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?is)<style[\s\S]*?</style>").expect("valid regex"));
static SCRIPT: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?is)<script[\s\S]*?</script>").expect("valid regex"));
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").expect("valid regex"));
static SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("valid regex"));

/// `htmlToText`: the plain-text alternative mail gets with each send.
pub fn html_to_text(html: &str) -> String {
	let text = STYLE.replace_all(html, "");
	let text = SCRIPT.replace_all(&text, "");
	let text = TAG.replace_all(&text, " ");
	let text = text
		.replace("&nbsp;", " ")
		.replace("&amp;", "&")
		.replace("&lt;", "<")
		.replace("&gt;", ">");
	SPACE.replace_all(&text, " ").trim().to_string()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn contact(status: &str, suppression: Option<&str>, deleted: bool) -> ContactState {
		ContactState {
			status: status.into(),
			suppression_reason: suppression.map(Into::into),
			deleted,
		}
	}

	#[test]
	fn normalizes_csv_emails() {
		assert_eq!(
			normalize_csv_emails([" A@x.com", "a@x.com", "junk", "", "b@y.com "]),
			vec!["a@x.com", "b@y.com"]
		);
	}

	#[test]
	fn allows_subscribed_contacts() {
		assert_eq!(
			skip_reason_for_contact(&contact("subscribed", None, false)),
			None
		);
	}

	#[test]
	fn skips_unsubscribed_blocked_suppressed_and_deleted() {
		use SkipReason::*;
		let cases = [
			(contact("unsubscribed", None, false), Unsubscribed),
			(contact("blocked", None, false), Blocked),
			(
				contact("subscribed", Some("hard_bounce"), false),
				Suppressed,
			),
			(contact("subscribed", None, true), Unsubscribed),
			(contact("blocked", Some("hard_bounce"), false), Blocked),
			(contact("weird", None, false), Unsubscribed),
		];
		for (c, want) in cases {
			assert_eq!(skip_reason_for_contact(&c), Some(want), "{c:?}");
		}
	}

	#[test]
	fn snapshot_keeps_suppressed_and_blocked_but_drops_unsubscribed() {
		assert!(!exclude_from_snapshot(&contact(
			"subscribed",
			Some("hard_bounce"),
			false
		)));
		assert!(!exclude_from_snapshot(&contact("blocked", None, false)));
		assert!(exclude_from_snapshot(&contact("unsubscribed", None, false)));
		assert!(exclude_from_snapshot(&contact("subscribed", None, true)));
	}

	#[test]
	fn html_to_text_strips_markup() {
		assert_eq!(
			html_to_text(
				"<STYLE>p{}</style><script>x()</SCRIPT><p>Hi&nbsp;<b>there</b> &amp; &lt;you&gt;</p>\n\n"
			),
			"Hi there & <you>"
		);
		assert_eq!(html_to_text(""), "");
	}
}
