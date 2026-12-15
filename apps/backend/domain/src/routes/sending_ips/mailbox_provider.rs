//! `MailboxProvider` / `MAILBOX_PROVIDERS` from `@reloop/db/schema/sending-ip`
//! as the API serializes it, over `reloop_send::mailbox_provider`
//! (`@reloop/db/mailbox-provider`: `recipientDomain`,
//! `classifyMailboxProvider`, shared with the mail service).

use reloop_send::mailbox_provider as shared;
use serde::Serialize;
use utoipa::ToSchema;

/// `MailboxProvider`. The order of [`MailboxProvider::ALL`] is
/// `MAILBOX_PROVIDERS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MailboxProvider {
	Gmail,
	Microsoft,
	Yahoo,
	Apple,
	Other,
}

impl MailboxProvider {
	/// `MAILBOX_PROVIDERS`, in display order.
	pub const ALL: [Self; 5] = [
		Self::Gmail,
		Self::Microsoft,
		Self::Yahoo,
		Self::Apple,
		Self::Other,
	];

	pub fn as_str(self) -> &'static str {
		match self {
			Self::Gmail => "gmail",
			Self::Microsoft => "microsoft",
			Self::Yahoo => "yahoo",
			Self::Apple => "apple",
			Self::Other => "other",
		}
	}

	/// Position in [`Self::ALL`].
	pub fn index(self) -> usize {
		self as usize
	}
}

impl From<shared::MailboxProvider> for MailboxProvider {
	fn from(provider: shared::MailboxProvider) -> Self {
		match provider {
			shared::MailboxProvider::Gmail => Self::Gmail,
			shared::MailboxProvider::Microsoft => Self::Microsoft,
			shared::MailboxProvider::Yahoo => Self::Yahoo,
			shared::MailboxProvider::Apple => Self::Apple,
			shared::MailboxProvider::Other => Self::Other,
		}
	}
}

/// `classifyMailboxProvider`: map a recipient address or domain onto the
/// mailbox provider that scores the sending IP. Consumer domains only;
/// Google Workspace and Microsoft 365 on custom domains classify as
/// `other`.
pub fn classify_mailbox_provider(email_or_domain: &str) -> MailboxProvider {
	shared::classify_mailbox_provider(email_or_domain).into()
}

#[cfg(test)]
mod tests {
	use super::*;

	// packages/db/test/ip-warmup.test.ts: "classifyMailboxProvider"
	#[test]
	fn maps_consumer_domains_onto_the_provider_that_scores_the_ip() {
		use MailboxProvider::*;
		assert_eq!(classify_mailbox_provider("user@gmail.com"), Gmail);
		assert_eq!(classify_mailbox_provider("USER@GoogleMail.com"), Gmail);
		assert_eq!(classify_mailbox_provider("ada@outlook.com"), Microsoft);
		assert_eq!(classify_mailbox_provider("ada@hotmail.co.uk"), Microsoft);
		assert_eq!(classify_mailbox_provider("ada@yahoo.com"), Yahoo);
		assert_eq!(classify_mailbox_provider("ada@aol.com"), Yahoo);
		assert_eq!(classify_mailbox_provider("ada@icloud.com"), Apple);
		assert_eq!(
			classify_mailbox_provider("ada@privaterelay.appleid.com"),
			Apple
		);
		assert_eq!(classify_mailbox_provider("ada@acme.com"), Other);
	}

	#[test]
	fn classifies_bare_and_odd_inputs() {
		assert_eq!(classify_mailbox_provider(""), MailboxProvider::Other);
		assert_eq!(
			classify_mailbox_provider("gmail.com."),
			MailboxProvider::Gmail
		);
		assert_eq!(
			classify_mailbox_provider("\u{FEFF}me.com\u{3000}"),
			MailboxProvider::Apple
		);
	}

	#[test]
	fn provider_order_and_names() {
		assert_eq!(
			MailboxProvider::ALL.map(MailboxProvider::as_str),
			["gmail", "microsoft", "yahoo", "apple", "other"]
		);
		for (i, p) in MailboxProvider::ALL.into_iter().enumerate() {
			assert_eq!(p.index(), i);
			assert_eq!(serde_json::to_value(p).unwrap(), p.as_str());
		}
	}
}
