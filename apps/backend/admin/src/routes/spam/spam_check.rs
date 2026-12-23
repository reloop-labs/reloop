//! The outbound spam verdict (`@reloop/db/spam-check` and
//! `@reloop/db/outbound-abuse`): the internal pattern scorer plus an Rspamd
//! scan of the message, merged into allow / flag / block. `POST
//! /v1/spam/check` runs it without sending.
//!
//! Fail-open on Rspamd outages: a down scanner degrades to the internal
//! scorer alone (`scan_with_rspamd` returns `None`).
//!
//! Env (same names and defaults as TS, read once): `RSPAMD_OUTBOUND_BLOCK_SCORE`
//! (15), `RSPAMD_OUTBOUND_FLAG_SCORE` (6), `RSPAMD_OUTBOUND_DISABLED`,
//! `RSPAMD_URL`, else `KUMOMTA_RSPAMD_URL`, else `http://reloop-spam:11333/checkv2`.

use std::{sync::LazyLock, time::Duration};

use chrono::{DateTime, Utc};
use regex::Regex;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

const DEFAULT_RSPAMD_URL: &str = "http://reloop-spam:11333/checkv2";
const TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_SYMBOLS: usize = 10;

/// `string | string[]` recipients.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum Recipients {
	One(String),
	Many(Vec<String>),
}

impl Recipients {
	/// `asList`: trimmed, empties dropped.
	fn list(value: Option<&Self>) -> Vec<String> {
		let raw: Vec<&str> = match value {
			None => Vec::new(),
			Some(Self::One(one)) => vec![one.as_str()],
			Some(Self::Many(many)) => many.iter().map(String::as_str).collect(),
		};
		raw.into_iter()
			.map(str::trim)
			.filter(|s| !s.is_empty())
			.map(str::to_string)
			.collect()
	}
}

/// `AdminModel.spamCheckBody`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpamCheckBody {
	#[serde(default)]
	pub organization_id: Option<String>,
	pub from: String,
	pub to: Recipients,
	#[serde(default)]
	pub cc: Option<Recipients>,
	#[serde(default)]
	pub bcc: Option<Recipients>,
	pub subject: String,
	#[serde(default)]
	pub text: Option<String>,
	#[serde(default)]
	pub html: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
	None,
	Medium,
	High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
	Allow,
	Flag,
	Block,
}

/// `OutboundAbuseScore`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutboundAbuseScore {
	pub severity: Severity,
	pub reasons: Vec<String>,
	pub phishing_token_count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct RspamdSymbol {
	pub name: String,
	pub score: f64,
}

/// `RspamdResult`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct RspamdResult {
	pub score: f64,
	pub action: String,
	/// Positive-scoring symbols, highest first.
	pub symbols: Vec<RspamdSymbol>,
}

/// `AdminModel.spamCheckResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct SpamCheckResult {
	pub verdict: Verdict,
	pub severity: Severity,
	pub reasons: Vec<String>,
	pub internal: OutboundAbuseScore,
	/// `null` when Rspamd was skipped, disabled or unreachable.
	pub rspamd: Option<RspamdResult>,
}

// ---- internal scorer (outbound-abuse.ts) ----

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

/// JS `\b` is ASCII-only, hence `(?-u:\b)`.
static PHISHING_TOKENS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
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
	.map(|(pattern, id)| (Regex::new(pattern).expect("phishing pattern compiles"), id))
	.collect()
});

static URL_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r#"(?i)https?://[^\s"'<>)\]]+"#).expect("url pattern compiles"));

static PHONE_LOCAL_PART: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^[0-9]{10,15}$").expect("phone pattern compiles"));

/// `recipientDomain` (mailbox-provider.ts).
fn recipient_domain(raw: &str) -> Option<String> {
	let raw = raw.trim().to_lowercase();
	if raw.is_empty() {
		return None;
	}
	let domain = match raw.rfind('@') {
		Some(at) => &raw[at + 1..],
		None => raw.as_str(),
	};
	let domain = domain.trim_end_matches('.');
	(!domain.is_empty() && domain.contains('.')).then(|| domain.to_string())
}

/// `isSmsGatewayAddress`.
pub fn is_sms_gateway_address(raw: &str) -> bool {
	// `Name <user@host>`: drop the closing bracket before matching the host.
	let domain = recipient_domain(raw.trim_end().trim_end_matches('>'));
	if domain
		.as_deref()
		.is_some_and(|d| SMS_GATEWAY_DOMAINS.contains(&d))
	{
		return true;
	}
	if domain
		.as_deref()
		.is_some_and(|d| NUMERIC_MAILBOX_DOMAINS.contains(&d))
	{
		return false;
	}
	let first = raw.split('@').next().unwrap_or_default();
	let local = first.rfind('<').map_or(first, |i| &first[i + 1..]).trim();
	PHONE_LOCAL_PART.is_match(local) && domain.is_some()
}

/// `countPhishingTokens`: the ids of the lure patterns found.
pub fn phishing_tokens(text: &str) -> Vec<&'static str> {
	PHISHING_TOKENS
		.iter()
		.filter(|(re, _)| re.is_match(text))
		.map(|(_, id)| *id)
		.collect()
}

/// `scoreOutboundAbuse`. High = a real customer never does this (carrier
/// SMS gateways, stacked phishing lure); medium = worth a Slack ping.
pub fn score_outbound_abuse(input: &SpamCheckBody) -> OutboundAbuseScore {
	let recipients: Vec<String> = [Some(&input.to), input.cc.as_ref(), input.bcc.as_ref()]
		.into_iter()
		.flat_map(|list| Recipients::list(list))
		.collect();
	let body = format!(
		"{} {} {} {}",
		input.from,
		input.subject,
		input.text.as_deref().unwrap_or_default(),
		input.html.as_deref().unwrap_or_default()
	);
	let phishing = phishing_tokens(&body);
	let count = phishing.len() as i64;
	let gateway_hits = recipients
		.iter()
		.filter(|r| is_sms_gateway_address(r))
		.count();

	let mut reasons = Vec::new();
	if gateway_hits > 0 {
		reasons.push("sms_gateway".to_string());
	}
	reasons.extend(phishing.iter().map(|id| format!("phish:{id}")));

	if gateway_hits > 0 || count >= 3 {
		return OutboundAbuseScore {
			severity: Severity::High,
			reasons,
			phishing_token_count: count,
		};
	}
	if count >= 1 && URL_RE.is_match(&body) {
		return OutboundAbuseScore {
			severity: Severity::Medium,
			reasons,
			phishing_token_count: count,
		};
	}
	if recipients.len() >= 25 {
		reasons.push("bulk_recipients".to_string());
		return OutboundAbuseScore {
			severity: Severity::Medium,
			reasons,
			phishing_token_count: count,
		};
	}
	OutboundAbuseScore {
		severity: Severity::None,
		reasons: Vec::new(),
		phishing_token_count: count,
	}
}

// ---- Rspamd ----

/// `SPAM_THRESHOLDS`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
	pub rspamd_block: f64,
	pub rspamd_flag: f64,
}

fn env_score(name: &str, default: f64) -> f64 {
	std::env::var(name)
		.ok()
		.and_then(|v| v.trim().parse::<f64>().ok())
		.filter(|v| v.is_finite())
		.unwrap_or(default)
}

static THRESHOLDS: LazyLock<Thresholds> = LazyLock::new(|| Thresholds {
	rspamd_block: env_score("RSPAMD_OUTBOUND_BLOCK_SCORE", 15.0),
	rspamd_flag: env_score("RSPAMD_OUTBOUND_FLAG_SCORE", 6.0),
});

/// `outboundRspamdUrl`: on unless `RSPAMD_OUTBOUND_DISABLED=true`.
fn outbound_rspamd_url() -> Option<String> {
	if std::env::var("RSPAMD_OUTBOUND_DISABLED").as_deref() == Ok("true") {
		return None;
	}
	let non_empty = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
	Some(
		non_empty("RSPAMD_URL")
			.or_else(|| non_empty("KUMOMTA_RSPAMD_URL"))
			.unwrap_or_else(|| DEFAULT_RSPAMD_URL.to_string()),
	)
}

fn strip_header_breaks(value: &str) -> String {
	static BREAKS: LazyLock<Regex> =
		LazyLock::new(|| Regex::new(r"[\r\n]+").expect("pattern compiles"));
	BREAKS.replace_all(value, " ").into_owned()
}

/// `"Acme <billing@acme.com>"` → `"billing@acme.com"`.
fn bare_address(value: &str) -> String {
	// `/<([^>]+)>/`: the first `<` followed by at least one non-`>` and a `>`.
	let inner = value
		.match_indices('<')
		.find_map(|(start, _)| {
			let rest = &value[start + 1..];
			rest.find('>')
				.filter(|end| *end > 0)
				.map(|end| &rest[..end])
		})
		.unwrap_or(value);
	strip_header_breaks(inner).trim().to_string()
}

/// `buildScanMessage`: a minimal RFC 5322 message. Date and Message-ID are
/// included so Rspamd does not add MISSING_DATE / MISSING_MID points the
/// real send (stamped by KumoMTA) never carries. Bcc is never a header.
pub fn build_scan_message(input: &SpamCheckBody, now: DateTime<Utc>) -> String {
	let boundary = "reloop-spam-scan";
	let to = Recipients::list(Some(&input.to)).join(", ");
	let cc = Recipients::list(input.cc.as_ref());
	let mut lines = vec![
		format!("From: {}", strip_header_breaks(&input.from)),
		format!("To: {}", strip_header_breaks(&to)),
	];
	if !cc.is_empty() {
		lines.push(format!("Cc: {}", strip_header_breaks(&cc.join(", "))));
	}
	lines.extend([
		format!("Subject: {}", strip_header_breaks(&input.subject)),
		format!("Date: {}", now.format("%a, %d %b %Y %H:%M:%S GMT")),
		format!(
			"Message-ID: <spam-scan-{}@reloop.sh>",
			now.timestamp_millis()
		),
		"MIME-Version: 1.0".to_string(),
	]);

	let text = input.text.as_deref().unwrap_or_default();
	let html = input.html.as_deref().unwrap_or_default();
	if !text.is_empty() && !html.is_empty() {
		lines.extend([
			format!("Content-Type: multipart/alternative; boundary=\"{boundary}\""),
			String::new(),
			format!("--{boundary}"),
			"Content-Type: text/plain; charset=utf-8".to_string(),
			String::new(),
			text.to_string(),
			format!("--{boundary}"),
			"Content-Type: text/html; charset=utf-8".to_string(),
			String::new(),
			html.to_string(),
			format!("--{boundary}--"),
			String::new(),
		]);
	} else {
		let (kind, content) = if html.is_empty() {
			("text/plain", text)
		} else {
			("text/html", html)
		};
		lines.extend([
			format!("Content-Type: {kind}; charset=utf-8"),
			String::new(),
			content.to_string(),
			String::new(),
		]);
	}
	lines.join("\r\n")
}

/// A symbol score as `Number(s?.score ?? 0)` read it; `None` for NaN.
fn symbol_score(symbol: &Value) -> Option<f64> {
	match symbol.get("score") {
		None | Some(Value::Null) => Some(0.0),
		Some(Value::Number(n)) => n.as_f64(),
		Some(Value::String(s)) if s.trim().is_empty() => Some(0.0),
		Some(Value::String(s)) => s.trim().parse().ok(),
		Some(Value::Bool(b)) => Some(f64::from(u8::from(*b))),
		Some(_) => None,
	}
}

/// Rspamd's `/checkv2` JSON, `None` when it is not a verdict.
pub fn parse_rspamd(data: &Value) -> Option<RspamdResult> {
	let score = data.get("score")?.as_f64()?;
	let action = data
		.get("action")
		.and_then(Value::as_str)
		.unwrap_or("no action")
		.to_string();
	let mut symbols: Vec<RspamdSymbol> = data
		.get("symbols")
		.and_then(Value::as_object)
		.map(|map| {
			map.iter()
				.filter_map(|(name, symbol)| {
					symbol_score(symbol).map(|score| RspamdSymbol {
						name: name.clone(),
						score,
					})
				})
				.filter(|s| s.score > 0.0)
				.collect()
		})
		.unwrap_or_default();
	symbols.sort_by(|a, b| b.score.total_cmp(&a.score));
	symbols.truncate(MAX_SYMBOLS);
	Some(RspamdResult {
		score,
		action,
		symbols,
	})
}

/// `scanWithRspamd`: POST the message to Rspamd `/checkv2`. `None` on any
/// failure (fail-open).
pub async fn scan_with_rspamd(
	http: &reqwest::Client,
	url: &str,
	message: String,
	organization_id: Option<&str>,
	from: &str,
) -> Option<RspamdResult> {
	let mut headers = HeaderMap::new();
	headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/plain"));
	// `User` marks the message as authenticated submission, so Rspamd skips
	// inbound-only checks (SPF of our relay IP, greylisting).
	if let Some(org) = organization_id.filter(|o| !o.is_empty()) {
		headers.insert("User", HeaderValue::from_str(org).ok()?);
	}
	let envelope_from = bare_address(from);
	if !envelope_from.is_empty() {
		headers.insert("From", HeaderValue::from_str(&envelope_from).ok()?);
	}
	let response = http
		.post(url)
		.headers(headers)
		.body(message)
		.timeout(TIMEOUT)
		.send()
		.await
		.map_err(
			|error| tracing::warn!(error = %error, "Rspamd scan failed; using the internal scorer"),
		)
		.ok()?;
	if !response.status().is_success() {
		tracing::warn!(status = %response.status(), "Rspamd scan refused; using the internal scorer");
		return None;
	}
	let data: Value = response.json().await.ok()?;
	parse_rspamd(&data)
}

/// `combineSpamVerdict`: merge internal + Rspamd signals into one verdict.
pub fn combine_spam_verdict(
	internal: &OutboundAbuseScore,
	rspamd: Option<&RspamdResult>,
	thresholds: Thresholds,
) -> (Verdict, Severity, Vec<String>) {
	let mut reasons = internal.reasons.clone();
	let blocks = rspamd.is_some_and(|r| r.score >= thresholds.rspamd_block);
	let flags = rspamd.is_some_and(|r| r.score >= thresholds.rspamd_flag);
	if let Some(r) = rspamd.filter(|_| flags) {
		reasons.push(format!("rspamd_score:{:.1}", r.score));
		reasons.extend(
			r.symbols
				.iter()
				.take(5)
				.map(|s| format!("rspamd:{}", s.name)),
		);
	}
	if internal.severity == Severity::High || blocks {
		return (Verdict::Block, Severity::High, reasons);
	}
	if internal.severity == Severity::Medium || flags {
		return (Verdict::Flag, Severity::Medium, reasons);
	}
	(Verdict::Allow, Severity::None, Vec::new())
}

fn result(internal: OutboundAbuseScore, rspamd: Option<RspamdResult>) -> SpamCheckResult {
	let (verdict, severity, reasons) =
		combine_spam_verdict(&internal, rspamd.as_ref(), *THRESHOLDS);
	SpamCheckResult {
		verdict,
		severity,
		reasons,
		internal,
		rspamd,
	}
}

/// `checkOutboundSpam`.
pub async fn check_outbound_spam(http: &reqwest::Client, input: &SpamCheckBody) -> SpamCheckResult {
	let internal = score_outbound_abuse(input);
	// Already a hard block: skip the network round-trip.
	if internal.severity == Severity::High {
		return result(internal, None);
	}
	let rspamd = match outbound_rspamd_url() {
		Some(url) => {
			scan_with_rspamd(
				http,
				&url,
				build_scan_message(input, Utc::now()),
				input.organization_id.as_deref(),
				&input.from,
			)
			.await
		}
		None => None,
	};
	result(internal, rspamd)
}

#[cfg(test)]
mod tests {
	use chrono::TimeZone;
	use serde_json::json;

	use super::*;

	fn body(value: Value) -> SpamCheckBody {
		serde_json::from_value(value).unwrap()
	}

	const T: Thresholds = Thresholds {
		rspamd_block: 15.0,
		rspamd_flag: 6.0,
	};

	#[test]
	fn sms_gateways_are_a_hard_block() {
		assert!(is_sms_gateway_address("5551234567@vtext.com"));
		assert!(is_sms_gateway_address("Bob <5551234567@example.com>"));
		assert!(is_sms_gateway_address("someone@tmomail.net"));
		assert!(!is_sms_gateway_address("bob@example.com"));
		assert!(!is_sms_gateway_address("5551234567"));
		assert!(!is_sms_gateway_address("1234567890@qq.com"));
		assert!(!is_sms_gateway_address("Li <13800138000@139.com>"));
		assert!(is_sms_gateway_address("Bob <x@tmomail.net>"));
		assert!(is_sms_gateway_address("1234567890@qq.com.evil.io"));
		let qq = score_outbound_abuse(&body(json!({
			"from": "noreply@mail.daziworks.com", "to": ["1234567890@qq.com"],
			"subject": "Yinjian device verification code",
			"text": "Enter this code in the Yinjian app: 258111"
		})));
		assert_eq!(qq.severity, Severity::None);
		let score = score_outbound_abuse(&body(json!({
			"from": "a@acme.com", "to": ["5551234567@vtext.com"], "subject": "hi"
		})));
		assert_eq!(score.severity, Severity::High);
		assert_eq!(score.reasons, vec!["sms_gateway"]);
	}

	#[test]
	fn phishing_lures() {
		let three = score_outbound_abuse(&body(json!({
			"from": "a@acme.com", "to": "b@example.com",
			"subject": "Your crypto wallet", "text": "Enter your seed phrase"
		})));
		assert_eq!(three.severity, Severity::High);
		assert_eq!(
			three.reasons,
			vec!["phish:crypto", "phish:wallet", "phish:seed_phrase"]
		);
		let one_with_link = score_outbound_abuse(&body(json!({
			"from": "a@acme.com", "to": "b@example.com",
			"subject": "Crypto news", "html": "<a href=\"https://x.test\">read</a>"
		})));
		assert_eq!(one_with_link.severity, Severity::Medium);
		assert_eq!(one_with_link.phishing_token_count, 1);
		let wallets = score_outbound_abuse(&body(json!({
			"from": "a@acme.com", "to": "b@example.com", "subject": "walletless"
		})));
		assert_eq!(wallets.severity, Severity::None);
		assert!(wallets.reasons.is_empty());
	}

	#[test]
	fn bulk_recipients_are_flagged() {
		let to: Vec<String> = (0..25).map(|i| format!("u{i}@example.com")).collect();
		let score = score_outbound_abuse(&body(json!({
			"from": "a@acme.com", "to": to, "subject": "hello"
		})));
		assert_eq!(score.severity, Severity::Medium);
		assert_eq!(score.reasons, vec!["bulk_recipients"]);
	}

	#[test]
	fn builds_a_scan_message() {
		let now = Utc.with_ymd_and_hms(2026, 12, 15, 9, 30, 0).unwrap();
		let message = build_scan_message(
			&body(json!({
				"from": "Acme <a@acme.com>", "to": [" b@example.com ", ""], "cc": "c@example.com",
				"bcc": "secret@example.com", "subject": "Hi\r\nBcc: injected", "text": "plain"
			})),
			now,
		);
		assert!(message.starts_with("From: Acme <a@acme.com>\r\nTo: b@example.com\r\nCc: c@example.com\r\nSubject: Hi Bcc: injected\r\n"));
		assert!(message.contains("Date: Tue, 15 Dec 2026 09:30:00 GMT\r\n"));
		assert!(message.contains("Content-Type: text/plain; charset=utf-8\r\n\r\nplain\r\n"));
		assert!(!message.contains("secret@example.com"));
		let both = build_scan_message(
			&body(
				json!({ "from": "a@acme.com", "to": "b@x.com", "subject": "s", "text": "t", "html": "<p>h</p>" }),
			),
			now,
		);
		assert!(both.contains("multipart/alternative; boundary=\"reloop-spam-scan\""));
		assert!(both.ends_with("--reloop-spam-scan--\r\n"));
	}

	#[test]
	fn bare_addresses() {
		assert_eq!(bare_address("Acme <billing@acme.com>"), "billing@acme.com");
		assert_eq!(bare_address(" a@b.com "), "a@b.com");
		assert_eq!(bare_address("<>"), "<>");
	}

	#[test]
	fn parses_rspamd_replies() {
		let parsed = parse_rspamd(&json!({
			"score": 7.5, "action": "add header",
			"symbols": { "A": { "score": 1.0 }, "B": { "score": 3 }, "C": { "score": -1 }, "D": {} }
		}))
		.unwrap();
		assert_eq!(parsed.action, "add header");
		let names: Vec<&str> = parsed.symbols.iter().map(|s| s.name.as_str()).collect();
		assert_eq!(names, vec!["B", "A"]);
		assert!(parse_rspamd(&json!({ "score": "7" })).is_none());
		assert_eq!(
			parse_rspamd(&json!({ "score": 1 })).unwrap().action,
			"no action"
		);
	}

	#[test]
	fn combines_verdicts() {
		let clean = OutboundAbuseScore {
			severity: Severity::None,
			reasons: vec![],
			phishing_token_count: 0,
		};
		let rspamd = |score: f64| RspamdResult {
			score,
			action: "x".into(),
			symbols: vec![RspamdSymbol {
				name: "BAYES_SPAM".into(),
				score: 5.0,
			}],
		};
		assert_eq!(
			combine_spam_verdict(&clean, None, T),
			(Verdict::Allow, Severity::None, vec![])
		);
		assert_eq!(
			combine_spam_verdict(&clean, Some(&rspamd(3.0)), T).0,
			Verdict::Allow
		);
		assert_eq!(
			combine_spam_verdict(&clean, Some(&rspamd(6.0)), T),
			(
				Verdict::Flag,
				Severity::Medium,
				vec!["rspamd_score:6.0".into(), "rspamd:BAYES_SPAM".into()]
			)
		);
		assert_eq!(
			combine_spam_verdict(&clean, Some(&rspamd(15.0)), T).0,
			Verdict::Block
		);
		let high = OutboundAbuseScore {
			severity: Severity::High,
			reasons: vec!["sms_gateway".into()],
			phishing_token_count: 0,
		};
		assert_eq!(
			combine_spam_verdict(&high, None, T),
			(Verdict::Block, Severity::High, vec!["sms_gateway".into()])
		);
	}

	#[test]
	fn response_shape() {
		let result = SpamCheckResult {
			verdict: Verdict::Allow,
			severity: Severity::None,
			reasons: vec![],
			internal: OutboundAbuseScore {
				severity: Severity::None,
				reasons: vec![],
				phishing_token_count: 0,
			},
			rspamd: None,
		};
		assert_eq!(
			serde_json::to_value(&result).unwrap(),
			json!({
				"verdict": "allow", "severity": "none", "reasons": [],
				"internal": { "severity": "none", "reasons": [], "phishingTokenCount": 0 },
				"rspamd": null
			})
		);
	}
}
