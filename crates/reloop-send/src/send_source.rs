//! `@reloop/db/email-send-source`: which product sent an email, from its
//! tags (`email_log.source`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EmailLogTag {
	pub name: String,
	pub value: String,
}

pub const SOURCES: &[&str] = &["transactional", "campaign", "automation", "smtp"];

/// `isEmailSendSource`.
pub fn is_email_send_source(value: &str) -> bool {
	SOURCES.contains(&value)
}

/// `sourceFromTags`.
pub fn source_from_tags(tags: Option<&[EmailLogTag]>) -> &'static str {
	for tag in tags.unwrap_or_default() {
		let name = tag.name.to_lowercase();
		if name == "campaign" {
			return "campaign";
		}
		if name == "automation" {
			return "automation";
		}
	}
	"transactional"
}

/// `tagValue`.
pub fn tag_value<'a>(tags: Option<&'a [EmailLogTag]>, name: &str) -> Option<&'a str> {
	let needle = name.to_lowercase();
	tags?
		.iter()
		.find(|tag| tag.name.to_lowercase() == needle)
		.map(|tag| tag.value.as_str())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn tag(name: &str, value: &str) -> EmailLogTag {
		EmailLogTag {
			name: name.into(),
			value: value.into(),
		}
	}

	#[test]
	fn source_from_tags_matches_ts() {
		assert_eq!(source_from_tags(None), "transactional");
		assert_eq!(source_from_tags(Some(&[tag("x", "y")])), "transactional");
		assert_eq!(source_from_tags(Some(&[tag("Campaign", "c1")])), "campaign");
		assert_eq!(
			source_from_tags(Some(&[tag("automation", "a"), tag("campaign", "c")])),
			"automation"
		);
		assert_eq!(
			tag_value(Some(&[tag("Campaign", "c1")]), "campaign"),
			Some("c1")
		);
		assert!(is_email_send_source("smtp"));
		assert!(!is_email_send_source("other"));
	}
}
