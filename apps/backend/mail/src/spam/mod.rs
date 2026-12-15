//! The outbound spam/abuse scan the send pipeline runs after suppressions
//! (`checkOutboundSpam` from `@reloop/db/spam-check`).
//!
//! The logic belongs in the shared crate (`reloop_send::spam_check`,
//! `reloop_send::outbound_abuse`, plus `@reloop/db/mailbox-provider`'s
//! `recipientDomain` it needs), since the domain service's SMTP
//! log-incoming runs the same scan; this module adapts it to the pipeline.

use reloop_send::{
	outbound_abuse::OutboundAbuseSeverity,
	spam_check::{self, SpamCheckDeps, SpamCheckInput},
};

use crate::{models::OneOrMany, state::AppState};

/// `SpamCheckInput` as the mail pipeline fills it.
pub struct OutboundSpamInput<'a> {
	pub organization_id: &'a str,
	pub from: &'a str,
	pub to: &'a OneOrMany,
	pub cc: Option<&'a OneOrMany>,
	pub bcc: Option<&'a OneOrMany>,
	pub subject: &'a str,
	pub text: Option<&'a str>,
	pub html: Option<&'a str>,
}

/// `SpamCheckResult.severity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
	None,
	Medium,
	High,
}

impl Severity {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::None => "none",
			Self::Medium => "medium",
			Self::High => "high",
		}
	}
}

/// What the pipeline reads of `SpamCheckResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpamCheck {
	pub severity: Severity,
	pub reasons: Vec<String>,
}

/// `checkOutboundSpam(input)`. An error propagates (500), as an exception
/// did in TS.
pub async fn check_outbound_spam(
	state: &AppState,
	input: OutboundSpamInput<'_>,
) -> anyhow::Result<SpamCheck> {
	fn refs(value: Option<&OneOrMany>) -> Vec<&str> {
		value.map_or_else(Vec::new, |v| {
			v.as_slice().iter().map(String::as_str).collect()
		})
	}
	let result = spam_check::check_outbound_spam(
		&SpamCheckInput {
			organization_id: Some(input.organization_id),
			from: Some(input.from),
			to: refs(Some(input.to)),
			cc: refs(input.cc),
			bcc: refs(input.bcc),
			subject: Some(input.subject),
			text: input.text,
			html: input.html,
			raw_message: None,
		},
		SpamCheckDeps::new(&state.http),
	)
	.await;
	Ok(SpamCheck {
		severity: match result.severity {
			OutboundAbuseSeverity::None => Severity::None,
			OutboundAbuseSeverity::Medium => Severity::Medium,
			OutboundAbuseSeverity::High => Severity::High,
		},
		reasons: result.reasons,
	})
}
