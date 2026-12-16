//! Pure abuse rules: cleaning an `abuse.suspected` payload before it is
//! stored, and deciding when an organization is restricted automatically.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// What the customer sees after an automatic restriction (dashboard banner,
/// `/dashboard/restricted` and the restriction email).
pub const DEFAULT_CUSTOMER_MESSAGE: &str = "We paused sending on your account because recent emails looked like phishing or scam messages. If this is a mistake, message our team here and we'll review it quickly.";

/// What a member of a suspended organization without a restriction message
/// sees (spam block, manual suspension).
pub const SUSPENDED_CUSTOMER_MESSAGE: &str =
	"Your account is suspended. Message our team here to review it.";

/// `restricted_by` for automatic restrictions.
pub const AUTO_ACTOR: &str = "auto";

/// Evidence code the send check adds when its phishing analysis alone
/// rates the message high (`reloop_send::outbound_abuse::PHISH_HIGH_EVIDENCE`).
/// Only these blocks count toward the automatic-restriction threshold:
/// SMS-gateway recipients, bulk recipients, the crypto token scorer,
/// Rspamd and link reputation alone block a send but never restrict the
/// account (a recipient address or echoed user content can trigger them).
pub const PHISH_HIGH_EVIDENCE: &str = "phish_high";

/// Days a dismissed or allowed event keeps its body excerpt and URLs.
pub const RETENTION_REVIEWED_DAYS: i64 = 30;
/// Days any event keeps its body excerpt and URLs.
pub const RETENTION_MAX_DAYS: i64 = 90;

pub const MAX_URLS: usize = 50;
pub const MAX_URL_CHARS: usize = 2048;
pub const MAX_EXCERPT_CHARS: usize = 2000;
/// Reasons and evidence codes kept per event.
pub const MAX_CODES: usize = 50;
pub const MAX_CODE_CHARS: usize = 300;
pub const MAX_SUBJECT_CHARS: usize = 998;
pub const MAX_FROM_CHARS: usize = 320;

/// Where the event came from (`abuse_event.source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Source {
	Api,
	Smtp,
	Reputation,
}

impl Source {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Api => "api",
			Self::Smtp => "smtp",
			Self::Reputation => "reputation",
		}
	}
}

/// The payload's `source`, or for publishers that predate it, `reputation`
/// when the reasons are the `logs` reputation codes and `api` otherwise.
pub fn infer_source(source: Option<&str>, reasons: &[String]) -> Source {
	match source.map(str::trim) {
		Some("api") => Source::Api,
		Some("smtp") => Source::Smtp,
		Some("reputation") => Source::Reputation,
		_ if reasons.iter().any(|r| r.starts_with("reputation_")) => Source::Reputation,
		_ => Source::Api,
	}
}

/// `value` without NUL bytes (Postgres rejects them in `text`), trimmed and
/// cut to `max_chars` characters; `None` when nothing is left.
pub fn clean_text(value: &str, max_chars: usize) -> Option<String> {
	let cleaned: String = value
		.trim()
		.chars()
		.filter(|c| *c != '\0')
		.take(max_chars)
		.collect();
	let cleaned = cleaned.trim_end();
	(!cleaned.is_empty()).then(|| cleaned.to_string())
}

/// Each item cleaned like [`clean_text`] (single line), empty ones dropped,
/// duplicates removed in order, at most `max_items`.
pub fn clean_list(values: &[String], max_items: usize, max_chars: usize) -> Vec<String> {
	let mut out: Vec<String> = Vec::new();
	for value in values {
		if out.len() >= max_items {
			break;
		}
		let Some(item) = clean_text(&value.replace(['\r', '\n', '\t'], " "), max_chars) else {
			continue;
		};
		if !out.contains(&item) {
			out.push(item);
		}
	}
	out
}

/// `url` without its query, fragment or credentials (they carry
/// magic-link, reset and tracking tokens): `scheme://host/path`.
pub fn redact_url(url: &str) -> String {
	let cut = url.find(['?', '#']).map_or(url, |i| &url[..i]);
	match cut.split_once("://") {
		Some((scheme, rest)) => {
			let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
			let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
			format!("{scheme}://{host}{path}")
		}
		None => cut.to_string(),
	}
}

/// Whether an event keeps its body excerpt and URLs: blocked sends,
/// strong evidence and phishing signals. Other events (bulk recipients,
/// reputation, Rspamd-only flags) are kept as metadata only.
pub fn keeps_content(action: &str, strong_evidence: bool, reasons: &[String]) -> bool {
	action == "blocked" || strong_evidence || reasons.iter().any(|r| r.starts_with("phish:"))
}

/// Whether a blocked event is a phishing block that counts toward the
/// automatic-restriction threshold (see [`PHISH_HIGH_EVIDENCE`]).
pub fn is_phishing_block(action: &str, evidence: &[String]) -> bool {
	action == "blocked" && evidence.iter().any(|e| e == PHISH_HIGH_EVIDENCE)
}

/// Why an organization is restricted automatically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
	/// The send check found strong evidence (DBL / Safe Browsing hit, or a
	/// credential form with a lookalike or spoofed brand).
	StrongEvidence,
	/// This many open blocked phishing sends within the last hour.
	BlockedSends(i64),
}

/// Whether an event should restrict its (active, unrestricted)
/// organization. Reputation events never do: bounce and complaint rates
/// have their own per-domain pause. Otherwise strong evidence restricts at
/// once, and a phishing block ([`is_phishing_block`]) when the hour's open
/// phishing blocks reach `threshold`; other blocks never do.
pub fn escalation_trigger(
	source: Source,
	strong_evidence: bool,
	phishing_block: bool,
	open_phishing_blocks_last_hour: i64,
	threshold: i64,
) -> Option<Trigger> {
	if source == Source::Reputation {
		return None;
	}
	if strong_evidence {
		return Some(Trigger::StrongEvidence);
	}
	(phishing_block && open_phishing_blocks_last_hour >= threshold.max(1))
		.then_some(Trigger::BlockedSends(open_phishing_blocks_last_hour))
}

/// The internal `restriction_reason` of an automatic restriction.
pub fn auto_reason(trigger: &Trigger, evidence: &[String]) -> String {
	match trigger {
		Trigger::StrongEvidence if evidence.is_empty() => {
			"Automatic: strong phishing evidence".to_string()
		}
		Trigger::StrongEvidence => format!(
			"Automatic: strong phishing evidence ({})",
			evidence
				.iter()
				.take(10)
				.map(String::as_str)
				.collect::<Vec<_>>()
				.join(", ")
		),
		Trigger::BlockedSends(count) => {
			format!("Automatic: {count} blocked phishing sends within an hour")
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn strings(values: &[&str]) -> Vec<String> {
		values.iter().map(|v| v.to_string()).collect()
	}

	#[test]
	fn source_is_read_or_inferred() {
		assert_eq!(infer_source(Some("smtp"), &[]), Source::Smtp);
		assert_eq!(infer_source(Some("api"), &[]), Source::Api);
		assert_eq!(
			infer_source(Some("reputation"), &strings(&["x"])),
			Source::Reputation
		);
		assert_eq!(
			infer_source(None, &strings(&["reputation_block:bounce_rate"])),
			Source::Reputation
		);
		assert_eq!(
			infer_source(Some("bogus"), &strings(&["sms_gateway"])),
			Source::Api
		);
		assert_eq!(infer_source(None, &[]), Source::Api);
	}

	#[test]
	fn text_is_cleaned_and_bounded() {
		assert_eq!(
			clean_text("  hi\0 there ", 100).as_deref(),
			Some("hi there")
		);
		assert_eq!(clean_text("   ", 100), None);
		assert_eq!(clean_text("\0", 100), None);
		assert_eq!(clean_text("héllo", 2).as_deref(), Some("hé"));
		let long = "x".repeat(5000);
		assert_eq!(
			clean_text(&long, MAX_EXCERPT_CHARS)
				.unwrap()
				.chars()
				.count(),
			MAX_EXCERPT_CHARS
		);
	}

	#[test]
	fn lists_are_deduped_and_capped() {
		let urls: Vec<String> = (0..80)
			.map(|i| format!("https://e{}.test/", i % 60))
			.collect();
		let cleaned = clean_list(&urls, MAX_URLS, MAX_URL_CHARS);
		assert_eq!(cleaned.len(), MAX_URLS);
		assert_eq!(cleaned[0], "https://e0.test/");
		assert_eq!(
			clean_list(&strings(&["a", " a ", "", "b\nc"]), 10, 10),
			strings(&["a", "b c"])
		);
	}

	#[test]
	fn strong_evidence_restricts_immediately() {
		assert_eq!(
			escalation_trigger(Source::Api, true, false, 0, 3),
			Some(Trigger::StrongEvidence)
		);
		assert_eq!(
			escalation_trigger(Source::Smtp, true, true, 0, 3),
			Some(Trigger::StrongEvidence)
		);
	}

	#[test]
	fn phishing_blocks_restrict_at_the_threshold() {
		assert_eq!(escalation_trigger(Source::Api, false, true, 2, 3), None);
		assert_eq!(
			escalation_trigger(Source::Api, false, true, 3, 3),
			Some(Trigger::BlockedSends(3))
		);
		// A threshold below 1 still needs a blocked send.
		assert_eq!(escalation_trigger(Source::Api, false, true, 0, 0), None);
	}

	#[test]
	fn other_blocks_never_restrict() {
		// SMS-gateway, bulk, token-scorer and Rspamd blocks are not
		// phishing blocks, however many there are.
		let sms = strings(&["sms_gateway"]);
		assert!(!is_phishing_block("blocked", &sms));
		assert_eq!(escalation_trigger(Source::Api, false, false, 50, 3), None);
		assert!(is_phishing_block(
			"blocked",
			&strings(&["credential_form", PHISH_HIGH_EVIDENCE])
		));
		assert!(!is_phishing_block(
			"allowed",
			&strings(&[PHISH_HIGH_EVIDENCE])
		));
	}

	#[test]
	fn reputation_events_never_restrict() {
		assert_eq!(
			escalation_trigger(Source::Reputation, true, true, 10, 3),
			None
		);
	}

	#[test]
	fn urls_lose_tokens_and_content_is_kept_only_for_phishing() {
		assert_eq!(
			redact_url("https://u:p@acme.com/reset/x?token=abc#f"),
			"https://acme.com/reset/x"
		);
		assert_eq!(redact_url("https://acme.com"), "https://acme.com");
		assert_eq!(redact_url("https://acme.com/?q=1"), "https://acme.com/");
		assert!(keeps_content("blocked", false, &[]));
		assert!(keeps_content("allowed", true, &[]));
		assert!(keeps_content(
			"allowed",
			false,
			&strings(&["phish:phrase:x"])
		));
		assert!(!keeps_content(
			"allowed",
			false,
			&strings(&["bulk_recipients"])
		));
	}

	#[test]
	fn auto_reasons_name_the_trigger() {
		assert_eq!(
			auto_reason(&Trigger::BlockedSends(4), &[]),
			"Automatic: 4 blocked phishing sends within an hour"
		);
		assert_eq!(
			auto_reason(
				&Trigger::StrongEvidence,
				&strings(&["credential_form", "lookalike_from"])
			),
			"Automatic: strong phishing evidence (credential_form, lookalike_from)"
		);
		assert_eq!(
			auto_reason(&Trigger::StrongEvidence, &[]),
			"Automatic: strong phishing evidence"
		);
	}
}
