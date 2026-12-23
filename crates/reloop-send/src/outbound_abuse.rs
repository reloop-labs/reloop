//! `@reloop/db/outbound-abuse` (`scoreOutboundAbuse`, `isSmsGatewayAddress`,
//! `countPhishingTokens`): the internal pattern scorer behind the outbound
//! spam verdict ([`crate::spam_check`]).
//!
//! On top of the TS scorer, [`crate::phishing`]'s signals (credential
//! forms, link text mismatches, brand look-alikes, lure phrases) feed the
//! same severity, and the score carries their evidence and the message's
//! links for link reputation and the `abuse.suspected` event.
//!
//! JS regexes without the `u` flag treat `\d` and `\b` as ASCII, so the
//! patterns below spell those out (`[0-9]`, `(?-u:\b)`).

use std::sync::LazyLock;

use regex::Regex;
use reloop_service::scope::js_trim;

use crate::{
	mailbox_provider::recipient_domain,
	phishing::{self, PhishingInput},
};

/// Evidence code for a message the phishing analysis alone rates high.
/// Blocks without it (SMS gateways, the token scorer, Rspamd, link
/// reputation alone) never count toward an automatic restriction.
pub const PHISH_HIGH_EVIDENCE: &str = "phish_high";

/// `OutboundAbuseSeverity` (ordered: `None < Medium < High`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OutboundAbuseSeverity {
	None,
	Medium,
	High,
}

impl OutboundAbuseSeverity {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::None => "none",
			Self::Medium => "medium",
			Self::High => "high",
		}
	}
}

/// `OutboundAbuseScore`, plus the phishing analysis's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundAbuseScore {
	pub severity: OutboundAbuseSeverity,
	pub reasons: Vec<String>,
	pub phishing_token_count: usize,
	/// Credential form dressed up as a brand (see
	/// [`phishing::PhishingAnalysis::strong_evidence`]).
	pub strong_evidence: bool,
	/// Machine codes (`credential_form`, `lookalike_link:<host>`, ...),
	/// kept even when the severity is none.
	pub evidence: Vec<String>,
	/// Unique http(s) URLs in the message, at most 50, off-site first,
	/// without query or fragment.
	pub urls: Vec<String>,
	/// Sites linked to other than the sender's own, suspicious ones first,
	/// at most 50 (link reputation input).
	pub offsite_sites: Vec<String>,
	/// One redacted URL per site in `offsite_sites` (Safe Browsing input).
	pub offsite_urls: Vec<String>,
}

impl OutboundAbuseScore {
	/// Nothing found.
	pub fn clean() -> Self {
		Self {
			severity: OutboundAbuseSeverity::None,
			reasons: Vec::new(),
			phishing_token_count: 0,
			strong_evidence: false,
			evidence: Vec::new(),
			urls: Vec::new(),
			offsite_sites: Vec::new(),
			offsite_urls: Vec::new(),
		}
	}
}

/// What `scoreOutboundAbuse` reads (`to`/`cc`/`bcc` are `string | string[]`,
/// given here as lists).
#[derive(Debug, Clone, Default)]
pub struct AbuseInput<'a> {
	pub from: Option<&'a str>,
	pub to: Vec<&'a str>,
	pub cc: Vec<&'a str>,
	pub bcc: Vec<&'a str>,
	pub subject: Option<&'a str>,
	pub text: Option<&'a str>,
	pub html: Option<&'a str>,
}

const SMS_GATEWAY_DOMAINS: &[&str] = &[
	"mms.mb.telus.com",
	"msg.telus.com",
	"sms.telus.com",
	"txt.att.net",
	"mms.att.net",
	"vtext.com",
	"vzwpix.com",
	"tmomail.net",
	"messaging.sprintpcs.com",
	"pm.sprint.com",
	"sms.mycricket.com",
	"mms.cricketwireless.net",
	"email.uscc.net",
	"mms.uscc.net",
	"sms.rogers.com",
	"pcs.rogers.com",
	"sms.fido.ca",
	"fido.ca",
	"vmobile.ca",
	"txt.bell.ca",
	"sms.sasktel.com",
	"myboostmobile.com",
	"sms.myboostmobile.com",
];

/// Real inboxes whose usernames are account or phone numbers (QQ Mail,
/// China Mobile/Telecom mail): a numeric local part there is not a phone.
const NUMERIC_MAILBOX_DOMAINS: &[&str] =
	&["qq.com", "vip.qq.com", "foxmail.com", "139.com", "189.cn"];

/// `PHISHING_TOKEN_RES`, in order.
static PHISHING_TOKEN_RES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
	[
		(r"(?i)(?-u:\b)cve-[0-9]", "cve"),
		(r"(?i)(?-u:\b)crypto(?-u:\b)", "crypto"),
		(r"(?i)(?-u:\b)wallet(?-u:\b)", "wallet"),
		(r"(?i)non-custodial", "non_custodial"),
		(r"(?i)seed phrase", "seed_phrase"),
		(r"(?i)private key", "private_key"),
		(r"(?i)connect your wallet", "connect_wallet"),
		(r"(?i)51k\+?\s*losses", "loss_lure"),
	]
	.into_iter()
	.map(|(re, id)| (Regex::new(re).expect("valid phishing token regex"), id))
	.collect()
});

static URL_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r#"(?i)https?://[^\s"'<>)\]]+"#).expect("valid url regex"));
static PHONE_LOCAL_PART_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^[0-9]{10,15}$").expect("valid phone regex"));
/// `/^.*</`: `.` stops at line terminators.
static ANGLE_PREFIX_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^[^\n\r\u{2028}\u{2029}]*<").expect("valid angle regex"));

fn as_recipients<'a>(list: &[&'a str]) -> Vec<&'a str> {
	list.iter()
		.map(|s| js_trim(s))
		.filter(|s| !s.is_empty())
		.collect()
}

/// `isSmsGatewayAddress`.
pub fn is_sms_gateway_address(raw: &str) -> bool {
	// `Name <user@host>`: drop the closing bracket before matching the host.
	let domain = recipient_domain(raw.trim_end().trim_end_matches('>'));
	if let Some(domain) = &domain
		&& SMS_GATEWAY_DOMAINS.contains(&domain.as_str())
	{
		return true;
	}
	if let Some(domain) = &domain
		&& NUMERIC_MAILBOX_DOMAINS.contains(&domain.as_str())
	{
		return false;
	}
	let first = raw.split('@').next().unwrap_or("");
	let local = ANGLE_PREFIX_RE.replace(first, "");
	let local = js_trim(&local);
	PHONE_LOCAL_PART_RE.is_match(local) && domain.is_some()
}

/// `countPhishingTokens`: `{ count, ids }`.
pub fn count_phishing_tokens(text: &str) -> (usize, Vec<&'static str>) {
	let ids: Vec<&'static str> = PHISHING_TOKEN_RES
		.iter()
		.filter(|(re, _)| re.is_match(text))
		.map(|(_, id)| *id)
		.collect();
	(ids.len(), ids)
}

/// `scoreOutboundAbuse`. High = a real customer never does this (carrier
/// SMS gateways, stacked phishing lure, credential harvesting). Medium =
/// worth a Slack ping, still deliver. None = leave the user on the normal
/// plan cap.
pub fn score_outbound_abuse(args: &AbuseInput<'_>) -> OutboundAbuseScore {
	let (ts_severity, mut reasons, phishing_count) = score_ts(args);
	let analysis = phishing::analyze(&PhishingInput {
		from: args.from,
		subject: args.subject,
		text: args.text,
		html: args.html,
	});
	let (phish_severity, phish_reasons) = analysis.verdict();
	let severity = ts_severity.max(phish_severity);
	let mut evidence = analysis.evidence();
	if phish_severity == OutboundAbuseSeverity::High {
		// The phishing analysis itself blocks (not the recipient-driven or
		// token rules above): what the admin service counts toward its
		// auto-restriction threshold.
		evidence.push(PHISH_HIGH_EVIDENCE.to_string());
	}
	if severity == OutboundAbuseSeverity::None {
		reasons.clear();
	} else {
		for reason in phish_reasons {
			if !reasons.contains(&reason) {
				reasons.push(reason);
			}
		}
	}
	OutboundAbuseScore {
		severity,
		reasons,
		phishing_token_count: phishing_count,
		strong_evidence: analysis.strong_evidence(),
		evidence,
		urls: analysis.urls,
		offsite_sites: analysis.offsite_sites,
		offsite_urls: analysis.offsite_urls,
	}
}

/// The TS scorer itself: severity, reasons (empty for none), token count.
fn score_ts(args: &AbuseInput<'_>) -> (OutboundAbuseSeverity, Vec<String>, usize) {
	let recipients: Vec<&str> = as_recipients(&args.to)
		.into_iter()
		.chain(as_recipients(&args.cc))
		.chain(as_recipients(&args.bcc))
		.collect();
	let mut reasons: Vec<String> = Vec::new();
	let body = format!(
		"{} {} {} {}",
		args.from.unwrap_or(""),
		args.subject.unwrap_or(""),
		args.text.unwrap_or(""),
		args.html.unwrap_or("")
	);
	let (phishing_count, phishing_ids) = count_phishing_tokens(&body);
	let gateway_hits = recipients
		.iter()
		.filter(|r| is_sms_gateway_address(r))
		.count();

	if gateway_hits > 0 {
		reasons.push("sms_gateway".to_string());
	}
	if phishing_count > 0 {
		reasons.extend(phishing_ids.iter().map(|id| format!("phish:{id}")));
	}

	if gateway_hits > 0 || phishing_count >= 3 {
		return (OutboundAbuseSeverity::High, reasons, phishing_count);
	}

	let has_url = URL_RE.is_match(&body);
	if phishing_count >= 1 && has_url {
		return (OutboundAbuseSeverity::Medium, reasons, phishing_count);
	}
	if recipients.len() >= 25 {
		reasons.push("bulk_recipients".to_string());
		return (OutboundAbuseSeverity::Medium, reasons, phishing_count);
	}

	(OutboundAbuseSeverity::None, Vec::new(), phishing_count)
}

/// Ported from `packages/db/test/outbound-abuse.test.ts`.
#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_normal_transactional_send_is_not_abuse() {
		let score = score_outbound_abuse(&AbuseInput {
			from: Some("billing@acme.com"),
			to: vec!["user@gmail.com"],
			subject: Some("Your invoice for September"),
			text: Some("Thanks for being a customer. https://acme.com/invoices/1"),
			..Default::default()
		});
		assert_eq!(score.severity, OutboundAbuseSeverity::None);
	}

	#[test]
	fn the_cve_telus_mms_campaign_is_blocked_as_high() {
		let score = score_outbound_abuse(&AbuseInput {
			from: Some("crypto.non-custodial-wallets@cve.patch-security.to"),
			to: vec!["4317342009@mms.mb.telus.com"],
			subject: Some("CVE-2026-48291"),
			text: Some(
				"qiw.to/vHGDW CRITICAL Security Alert (CVE-2026-48291) bypasses crypto wallet security resulting to 51k+ losses in 8 hours",
			),
			..Default::default()
		});
		assert_eq!(score.severity, OutboundAbuseSeverity::High);
		assert!(score.reasons.contains(&"sms_gateway".to_string()));
	}

	#[test]
	fn stacked_phishing_tokens_without_a_gateway_are_still_high() {
		let score = score_outbound_abuse(&AbuseInput {
			from: Some("alert@example.com"),
			to: vec!["victim@gmail.com"],
			subject: Some("CVE-2026-48291 crypto wallet"),
			text: Some("Non-custodial wallet drain. Connect your wallet."),
			..Default::default()
		});
		assert_eq!(score.severity, OutboundAbuseSeverity::High);
	}

	#[test]
	fn one_phishing_token_plus_a_url_is_medium() {
		let score = score_outbound_abuse(&AbuseInput {
			from: Some("alerts@exchange.com"),
			to: vec!["user@gmail.com"],
			subject: Some("Wallet maintenance"),
			text: Some("See https://exchange.com/status"),
			..Default::default()
		});
		assert_eq!(score.severity, OutboundAbuseSeverity::Medium);
	}

	#[test]
	fn twenty_five_recipients_is_medium_bulk() {
		let to: Vec<String> = (0..25).map(|i| format!("u{i}@gmail.com")).collect();
		let score = score_outbound_abuse(&AbuseInput {
			from: Some("hello@acme.com"),
			to: to.iter().map(String::as_str).collect(),
			subject: Some("Product update"),
			text: Some("We shipped a feature."),
			..Default::default()
		});
		assert_eq!(score.severity, OutboundAbuseSeverity::Medium);
		assert!(score.reasons.contains(&"bulk_recipients".to_string()));
	}

	#[test]
	fn sms_gateway_addresses() {
		assert!(is_sms_gateway_address("x@vtext.com"));
		assert!(is_sms_gateway_address("Bob <4317342009@example.com>"));
		assert!(!is_sms_gateway_address("4317342009@localhost"));
		assert!(!is_sms_gateway_address("bob@example.com"));
		assert!(!is_sms_gateway_address("1234567890@qq.com"));
		assert!(!is_sms_gateway_address("Li <13800138000@139.com>"));
		assert!(!is_sms_gateway_address("1234567890@foxmail.com"));
		assert!(is_sms_gateway_address("Bob <x@tmomail.net>"));
		assert!(is_sms_gateway_address("1234567890@qq.com.evil.io"));
		assert!(is_sms_gateway_address("1234567890@notqq.com"));
		assert_eq!(
			count_phishing_tokens("seed phrase, private key").1,
			vec!["seed_phrase", "private_key"]
		);
	}

	#[test]
	fn verification_code_to_numeric_qq_inbox_is_not_abuse() {
		let score = score_outbound_abuse(&AbuseInput {
			from: Some("noreply@mail.daziworks.com"),
			to: vec!["1234567890@qq.com"],
			subject: Some("Yinjian device verification code"),
			text: Some(
				"Enter this code in the Yinjian app to verify your email address: 258111. This code expires in 5 minutes.",
			),
			..Default::default()
		});
		assert_eq!(score.severity, OutboundAbuseSeverity::None);
		assert!(score.reasons.is_empty());
	}

	#[test]
	fn phishing_signals_feed_the_severity_and_carry_evidence() {
		let score = score_outbound_abuse(&AbuseInput {
			from: Some("PayPal Service <service@paypa1-secure.com>"),
			to: vec!["victim@gmail.com"],
			subject: Some("Action required"),
			html: Some(
				r#"<form action="https://paypa1-secure.com/s"><input type="password" name="p"></form>"#,
			),
			..Default::default()
		});
		assert_eq!(score.severity, OutboundAbuseSeverity::High);
		assert!(score.strong_evidence);
		assert!(score.reasons.contains(&"phish:credential_form".to_string()));
		assert!(score.evidence.contains(&"lookalike_from".to_string()));
		assert!(score.evidence.contains(&PHISH_HIGH_EVIDENCE.to_string()));
	}

	#[test]
	fn token_and_gateway_blocks_are_not_phishing_blocks() {
		// A wallet's own security tips: the token scorer blocks it, the
		// phishing analysis does not, so it never escalates.
		let tips = score_outbound_abuse(&AbuseInput {
			from: Some("Acme Wallet <security@acmewallet.com>"),
			to: vec!["user@gmail.com"],
			subject: Some("Security tips"),
			text: Some(
				"Keep your crypto safe. Never share your seed phrase or private key. Your wallet is yours. https://acmewallet.com/security",
			),
			..Default::default()
		});
		assert_eq!(tips.severity, OutboundAbuseSeverity::High);
		assert!(!tips.evidence.contains(&PHISH_HIGH_EVIDENCE.to_string()));
		assert!(!tips.strong_evidence);

		let gateway = score_outbound_abuse(&AbuseInput {
			from: Some("Acme <welcome@acme.com>"),
			to: vec!["5551234567@gmail.com"],
			subject: Some("Welcome"),
			text: Some("Welcome! https://acme.com/start"),
			..Default::default()
		});
		assert!(!gateway.evidence.contains(&PHISH_HIGH_EVIDENCE.to_string()));
	}

	#[test]
	fn verified_clean_mail_is_clean_end_to_end() {
		for (from, subject, html) in [
			(
				"Acme <no-reply@acme.com>",
				"Reset your password",
				r#"<a href="https://acme.com/reset?t=1">Reset password</a>"#,
			),
			(
				"Acme <auth@acme.com>",
				"Your login link",
				r#"<a href="https://app.acme.com/login?magic=x">https://app.acme.com/login?magic=x</a>"#,
			),
			(
				"Acme <billing@acme.com>",
				"Receipt",
				r#"<a href="https://pay.stripe.com/receipts/x">View receipt</a>"#,
			),
		] {
			let score = score_outbound_abuse(&AbuseInput {
				from: Some(from),
				to: vec!["user@gmail.com"],
				subject: Some(subject),
				html: Some(html),
				..Default::default()
			});
			assert_eq!(score.severity, OutboundAbuseSeverity::None, "{subject}");
			assert!(!score.strong_evidence);
		}
	}

	#[test]
	fn evidence_and_links_are_kept_when_clean() {
		let score = score_outbound_abuse(&AbuseInput {
			from: Some("Acme <billing@acme.com>"),
			to: vec!["user@gmail.com"],
			subject: Some("Your invoice"),
			text: Some("View it at https://acme.com/invoices/1 or https://paypa1.com"),
			..Default::default()
		});
		assert_eq!(score.severity, OutboundAbuseSeverity::None);
		assert!(score.reasons.is_empty());
		assert!(!score.strong_evidence);
		assert_eq!(
			score.evidence,
			vec!["lookalike_link:paypa1.com".to_string()]
		);
		assert_eq!(score.urls.len(), 2);
		assert_eq!(score.offsite_sites, vec!["paypa1.com".to_string()]);
	}

	#[test]
	fn ts_reasons_come_first_and_are_not_duplicated() {
		let score = score_outbound_abuse(&AbuseInput {
			from: Some("Acme <a@acme.com>"),
			to: vec!["4317342009@mms.mb.telus.com"],
			subject: Some("hi"),
			html: Some(r#"<form><input type="password"></form>"#),
			..Default::default()
		});
		assert_eq!(score.reasons[0], "sms_gateway");
		assert!(score.reasons.contains(&"phish:credential_form".to_string()));
	}
}
