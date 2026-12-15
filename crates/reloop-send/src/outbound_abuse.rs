//! `@reloop/db/outbound-abuse` (`scoreOutboundAbuse`, `isSmsGatewayAddress`,
//! `countPhishingTokens`): the internal pattern scorer behind the outbound
//! spam verdict ([`crate::spam_check`]).
//!
//! JS regexes without the `u` flag treat `\d` and `\b` as ASCII, so the
//! patterns below spell those out (`[0-9]`, `(?-u:\b)`).

use std::sync::LazyLock;

use regex::Regex;
use reloop_service::scope::js_trim;

use crate::mailbox_provider::recipient_domain;

/// `OutboundAbuseSeverity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// `OutboundAbuseScore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundAbuseScore {
	pub severity: OutboundAbuseSeverity,
	pub reasons: Vec<String>,
	pub phishing_token_count: usize,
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
	let domain = recipient_domain(raw);
	if let Some(domain) = &domain
		&& SMS_GATEWAY_DOMAINS.contains(&domain.as_str())
	{
		return true;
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
/// SMS gateways, stacked phishing lure). Medium = worth a Slack ping, still
/// deliver. None = leave the user on the normal plan cap.
pub fn score_outbound_abuse(args: &AbuseInput<'_>) -> OutboundAbuseScore {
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
		return OutboundAbuseScore {
			severity: OutboundAbuseSeverity::High,
			reasons,
			phishing_token_count: phishing_count,
		};
	}

	let has_url = URL_RE.is_match(&body);
	if phishing_count >= 1 && has_url {
		return OutboundAbuseScore {
			severity: OutboundAbuseSeverity::Medium,
			reasons,
			phishing_token_count: phishing_count,
		};
	}
	if recipients.len() >= 25 {
		reasons.push("bulk_recipients".to_string());
		return OutboundAbuseScore {
			severity: OutboundAbuseSeverity::Medium,
			reasons,
			phishing_token_count: phishing_count,
		};
	}

	OutboundAbuseScore {
		severity: OutboundAbuseSeverity::None,
		reasons: Vec::new(),
		phishing_token_count: phishing_count,
	}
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
		assert_eq!(
			count_phishing_tokens("seed phrase, private key").1,
			vec!["seed_phrase", "private_key"]
		);
	}
}
