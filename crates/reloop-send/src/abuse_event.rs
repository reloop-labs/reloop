//! The `abuse.suspected` bus payload both send paths publish
//! (`AbusePayload` in `@reloop/bus` `types.ts`), so the mail API and SMTP
//! log-incoming send the same shape.

use serde::Serialize;

use crate::{html_to_text::html_to_text, phishing::strip_tags, spam_check::SpamCheckResult};

/// Characters kept in [`body_excerpt`].
pub const BODY_EXCERPT_MAX: usize = 2_000;

/// Where the message came from (`source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbuseSource {
	Api,
	Smtp,
}

impl AbuseSource {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Api => "api",
			Self::Smtp => "smtp",
		}
	}
}

/// `abuse.suspected`.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AbuseSuspected {
	pub organization_id: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub email_log_id: Option<String>,
	pub from_email: String,
	pub subject: String,
	pub recipient_count: i64,
	/// `medium` | `high`.
	pub severity: &'static str,
	pub reasons: Vec<String>,
	/// `blocked` | `allowed`.
	pub action: &'static str,
	pub timestamp: String,
	pub source: &'static str,
	pub urls: Vec<String>,
	pub body_excerpt: String,
	pub strong_evidence: bool,
	pub evidence: Vec<String>,
}

/// What a caller knows about the message besides the scan result.
pub struct AbuseMessage<'a> {
	pub organization_id: &'a str,
	pub from_email: &'a str,
	pub subject: &'a str,
	pub recipient_count: i64,
	pub text: Option<&'a str>,
	pub html: Option<&'a str>,
	pub source: AbuseSource,
	/// ISO 8601, like `Date.toISOString()`.
	pub timestamp: String,
}

impl AbuseSuspected {
	/// The payload for a flagged or blocked message; `None` when the scan
	/// found nothing (severity none).
	pub fn from_scan(message: AbuseMessage<'_>, scan: &SpamCheckResult) -> Option<Self> {
		let severity = match scan.severity {
			crate::outbound_abuse::OutboundAbuseSeverity::None => return None,
			crate::outbound_abuse::OutboundAbuseSeverity::Medium => "medium",
			crate::outbound_abuse::OutboundAbuseSeverity::High => "high",
		};
		Some(Self {
			organization_id: message.organization_id.to_string(),
			email_log_id: None,
			from_email: message.from_email.to_string(),
			subject: message.subject.to_string(),
			recipient_count: message.recipient_count,
			severity,
			reasons: scan.reasons.clone(),
			action: if severity == "high" {
				"blocked"
			} else {
				"allowed"
			},
			timestamp: message.timestamp,
			source: message.source.as_str(),
			urls: scan.urls.clone(),
			body_excerpt: body_excerpt(message.text, message.html),
			strong_evidence: scan.strong_evidence,
			evidence: scan.evidence.clone(),
		})
	}
}

/// The first [`BODY_EXCERPT_MAX`] characters of the message as text: the
/// text part, else the HTML converted (tags stripped if conversion fails).
/// Blank lines collapsed.
pub fn body_excerpt(text: Option<&str>, html: Option<&str>) -> String {
	let text = text.map(str::trim).filter(|t| !t.is_empty());
	let source = match text {
		Some(text) => text.to_string(),
		None => {
			let html = html.unwrap_or("");
			if html.trim().is_empty() {
				return String::new();
			}
			// Convert a bounded prefix: the excerpt only needs the start.
			let prefix: String = html.chars().take(200_000).collect();
			html_to_text(&prefix).unwrap_or_else(|_| strip_tags(&prefix))
		}
	};
	let mut out = String::new();
	let mut chars = 0;
	let mut blank_run = 0;
	for line in source.replace("\r\n", "\n").split('\n') {
		let line = line.trim_end();
		if line.trim().is_empty() {
			blank_run += 1;
			if blank_run > 1 {
				continue;
			}
		} else {
			blank_run = 0;
		}
		if !out.is_empty() {
			out.push('\n');
			chars += 1;
		}
		out.push_str(line);
		chars += line.chars().count();
		if chars > BODY_EXCERPT_MAX {
			break;
		}
	}
	out.trim().chars().take(BODY_EXCERPT_MAX).collect()
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		outbound_abuse::{OutboundAbuseScore, OutboundAbuseSeverity},
		spam_check::SpamVerdict,
	};

	fn scan(severity: OutboundAbuseSeverity) -> SpamCheckResult {
		SpamCheckResult {
			verdict: SpamVerdict::Block,
			severity,
			reasons: vec!["phish:dbl_link".into()],
			internal: OutboundAbuseScore::clean(),
			rspamd: None,
			strong_evidence: true,
			evidence: vec!["dbl_link:evil.xyz:phish".into()],
			urls: vec!["https://evil.xyz/a".into()],
		}
	}

	fn message() -> AbuseMessage<'static> {
		AbuseMessage {
			organization_id: "org_1",
			from_email: "a@acme.com",
			subject: "Hi",
			recipient_count: 2,
			text: None,
			html: Some("<p>Hello</p><p>World</p>"),
			source: AbuseSource::Smtp,
			timestamp: "2026-12-16T10:00:00.000Z".into(),
		}
	}

	#[test]
	fn payload_matches_the_bus_contract() {
		let payload =
			AbuseSuspected::from_scan(message(), &scan(OutboundAbuseSeverity::High)).unwrap();
		let value = serde_json::to_value(&payload).unwrap();
		assert_eq!(
			value,
			serde_json::json!({
				"organizationId": "org_1",
				"fromEmail": "a@acme.com",
				"subject": "Hi",
				"recipientCount": 2,
				"severity": "high",
				"reasons": ["phish:dbl_link"],
				"action": "blocked",
				"timestamp": "2026-12-16T10:00:00.000Z",
				"source": "smtp",
				"urls": ["https://evil.xyz/a"],
				"bodyExcerpt": "Hello\n\nWorld",
				"strongEvidence": true,
				"evidence": ["dbl_link:evil.xyz:phish"],
			})
		);
		let medium =
			AbuseSuspected::from_scan(message(), &scan(OutboundAbuseSeverity::Medium)).unwrap();
		assert_eq!(medium.action, "allowed");
		assert!(AbuseSuspected::from_scan(message(), &scan(OutboundAbuseSeverity::None)).is_none());
	}

	#[test]
	fn excerpt_prefers_text_and_is_capped() {
		assert_eq!(
			body_excerpt(Some(" plain \r\n\r\n\r\n\r\nnext"), Some("<b>x</b>")),
			"plain\n\nnext"
		);
		let long = "a".repeat(5_000);
		assert_eq!(
			body_excerpt(Some(&long), None).chars().count(),
			BODY_EXCERPT_MAX
		);
		let wide = "é".repeat(3_000);
		assert_eq!(
			body_excerpt(Some(&wide), None).chars().count(),
			BODY_EXCERPT_MAX
		);
		assert_eq!(body_excerpt(None, None), "");
		assert_eq!(body_excerpt(Some("  "), Some("  ")), "");
	}
}
