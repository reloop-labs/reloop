//! `@reloop/db/spam-check` (`checkOutboundSpam`, `scanWithRspamd`,
//! `buildScanMessage`, `combineSpamVerdict`, `outboundRspamdUrl`,
//! `SPAM_THRESHOLDS`): one outbound spam verdict for every send path.
//!
//! Combines the internal pattern scorer ([`crate::outbound_abuse`]) with an
//! Rspamd scan of the outgoing message. Mail API, SMTP (log-incoming) and
//! the admin spam-check endpoint all call [`check_outbound_spam`], so a
//! message gets the same verdict however it was submitted.
//!
//! Fail-open on Rspamd outages: a down scanner degrades to the internal
//! scorer alone rather than taking down all mail.
//!
//! Link reputation ([`crate::link_reputation`]: Spamhaus DBL, Google Safe
//! Browsing) runs alongside Rspamd on the sites the message links to. A
//! listed link blocks the send. It is strong evidence (which the admin
//! service escalates to an account restriction straight away) only for a
//! phishing / malware listing in a message whose sender-controlled parts
//! also point at phishing: a credential form, a form posting off-site, a
//! look-alike From domain or a brand-spoofing display name. A listed link
//! alone may be user content (a profile name, a comment) the customer's
//! app echoes into its own notifications, so it blocks that message and
//! goes to review instead.
//!
//! Env (same names as TS): `RSPAMD_OUTBOUND_BLOCK_SCORE` (15) and
//! `RSPAMD_OUTBOUND_FLAG_SCORE` (6), read once; `RSPAMD_OUTBOUND_DISABLED`,
//! `RSPAMD_URL`, `KUMOMTA_RSPAMD_URL` per call.

use std::{sync::LazyLock, time::Duration};

use chrono::Utc;
use serde_json::Value;

use crate::{
	link_reputation::LinkReputation,
	outbound_abuse::{AbuseInput, OutboundAbuseScore, OutboundAbuseSeverity, score_outbound_abuse},
};

/// `SpamVerdict`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpamVerdict {
	Allow,
	Flag,
	Block,
}

impl SpamVerdict {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Allow => "allow",
			Self::Flag => "flag",
			Self::Block => "block",
		}
	}
}

/// `SpamCheckResult.severity` (`none` / `medium` / `high`).
pub type SpamSeverity = OutboundAbuseSeverity;

/// `RspamdResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct RspamdResult {
	pub score: f64,
	pub action: String,
	/// Positive-scoring symbols, highest first.
	pub symbols: Vec<RspamdSymbol>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RspamdSymbol {
	pub name: String,
	pub score: f64,
}

/// `SpamCheckInput` (`to`/`cc`/`bcc` as lists).
#[derive(Debug, Clone, Default)]
pub struct SpamCheckInput<'a> {
	pub organization_id: Option<&'a str>,
	pub from: Option<&'a str>,
	pub to: Vec<&'a str>,
	pub cc: Vec<&'a str>,
	pub bcc: Vec<&'a str>,
	pub subject: Option<&'a str>,
	pub text: Option<&'a str>,
	pub html: Option<&'a str>,
	/// Full RFC 5322 message (SMTP path). Scanned as-is instead of rebuilt.
	pub raw_message: Option<&'a str>,
	/// The From header with its display name (`"Name <a@b.com>"`) when
	/// `from` is only the envelope sender (SMTP). Read by the phishing
	/// analysis (brand spoof, look-alike From); Rspamd still gets `from`.
	pub header_from: Option<&'a str>,
}

/// `SpamCheckResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct SpamCheckResult {
	pub verdict: SpamVerdict,
	/// Bus/Slack severity: block → high, flag → medium.
	pub severity: SpamSeverity,
	pub reasons: Vec<String>,
	pub internal: OutboundAbuseScore,
	/// `None` when Rspamd was skipped, disabled, or unreachable.
	pub rspamd: Option<RspamdResult>,
	/// A credential form dressed up as a brand, or a phishing / malware
	/// listed link next to a sender-controlled phishing signal. Always a
	/// block.
	pub strong_evidence: bool,
	/// Machine codes from the phishing analysis and link reputation.
	pub evidence: Vec<String>,
	/// Unique http(s) URLs in the message, at most 50, without query or
	/// fragment.
	pub urls: Vec<String>,
}

/// `SpamCheckDeps`: `fetch` is the client; `rspamd_url` `None` means "not
/// given" (use [`outbound_rspamd_url`]) and `Some(None)` disables the scan.
/// `link_reputation` `None` means the process-wide
/// [`LinkReputation::global`].
#[derive(Clone, Copy)]
pub struct SpamCheckDeps<'a> {
	pub client: &'a reqwest::Client,
	pub rspamd_url: Option<Option<&'a str>>,
	pub timeout_ms: Option<u64>,
	pub link_reputation: Option<&'a LinkReputation>,
}

impl<'a> SpamCheckDeps<'a> {
	pub fn new(client: &'a reqwest::Client) -> Self {
		Self {
			client,
			rspamd_url: None,
			timeout_ms: None,
			link_reputation: None,
		}
	}
}

/// `SPAM_THRESHOLDS`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpamThresholds {
	pub rspamd_block: f64,
	pub rspamd_flag: f64,
}

/// `Number(process.env.X ?? default)`: trimmed, empty is 0, junk is NaN.
fn env_number(name: &str, default: &str) -> f64 {
	let raw = std::env::var(name).unwrap_or_else(|_| default.to_string());
	js_number(&raw)
}

/// JS `Number(string)` for decimal input (`Infinity` included).
fn js_number(raw: &str) -> f64 {
	let s = reloop_service::scope::js_trim(raw);
	if s.is_empty() {
		return 0.0;
	}
	match s {
		"Infinity" | "+Infinity" => return f64::INFINITY,
		"-Infinity" => return f64::NEG_INFINITY,
		_ => {}
	}
	let lower = s.to_ascii_lowercase();
	if lower.contains("inf") || lower.contains("nan") {
		return f64::NAN;
	}
	for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
		if let Some(digits) = lower.strip_prefix(prefix) {
			return u64::from_str_radix(digits, radix).map_or(f64::NAN, |n| n as f64);
		}
	}
	s.parse::<f64>().unwrap_or(f64::NAN)
}

pub static SPAM_THRESHOLDS: LazyLock<SpamThresholds> = LazyLock::new(|| SpamThresholds {
	rspamd_block: env_number("RSPAMD_OUTBOUND_BLOCK_SCORE", "15"),
	rspamd_flag: env_number("RSPAMD_OUTBOUND_FLAG_SCORE", "6"),
});

const DEFAULT_RSPAMD_URL: &str = "http://reloop-spam:11333/checkv2";
const DEFAULT_TIMEOUT_MS: u64 = 1500;
const MAX_SYMBOLS: usize = 10;

fn env_non_empty(name: &str) -> Option<String> {
	std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// `outboundRspamdUrl`: on unless `RSPAMD_OUTBOUND_DISABLED=true`; reuses
/// the inbound `KUMOMTA_RSPAMD_URL` every install already sets.
pub fn outbound_rspamd_url() -> Option<String> {
	if std::env::var("RSPAMD_OUTBOUND_DISABLED").as_deref() == Ok("true") {
		return None;
	}
	Some(
		env_non_empty("RSPAMD_URL")
			.or_else(|| env_non_empty("KUMOMTA_RSPAMD_URL"))
			.unwrap_or_else(|| DEFAULT_RSPAMD_URL.to_string()),
	)
}

fn as_list<'a>(value: &[&'a str]) -> Vec<&'a str> {
	value
		.iter()
		.map(|s| reloop_service::scope::js_trim(s))
		.filter(|s| !s.is_empty())
		.collect()
}

/// `value.replace(/[\r\n]+/g, " ")`.
fn strip_header_breaks(value: &str) -> String {
	let mut out = String::with_capacity(value.len());
	let mut in_break = false;
	for c in value.chars() {
		if c == '\r' || c == '\n' {
			if !in_break {
				out.push(' ');
				in_break = true;
			}
		} else {
			out.push(c);
			in_break = false;
		}
	}
	out
}

/// `"Acme <billing@acme.com>"` → `"billing@acme.com"` (`/<([^>]+)>/`).
fn bare_address(value: &str) -> String {
	// The first `<` followed by one or more non-`>` and a `>`; JS tries each
	// `<` in turn.
	let angle = value.match_indices('<').find_map(|(i, _)| {
		let rest = &value[i + 1..];
		let end = rest.find('>')?;
		(end > 0).then(|| &rest[..end])
	});
	reloop_service::scope::js_trim(&strip_header_breaks(angle.unwrap_or(value))).to_string()
}

/// `new Date().toUTCString()`.
fn utc_string() -> String {
	Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// `buildScanMessage`: a minimal RFC 5322 message for scanning. Date and
/// Message-ID are included so Rspamd does not add MISSING_DATE /
/// MISSING_MID points the real send (which KumoMTA stamps) would never
/// carry. Bcc is never written as a header.
pub fn build_scan_message(input: &SpamCheckInput<'_>) -> String {
	let boundary = "reloop-spam-scan";
	let cc = as_list(&input.cc);
	let mut headers = vec![
		format!("From: {}", strip_header_breaks(input.from.unwrap_or(""))),
		format!(
			"To: {}",
			strip_header_breaks(&as_list(&input.to).join(", "))
		),
	];
	if !cc.is_empty() {
		headers.push(format!("Cc: {}", strip_header_breaks(&cc.join(", "))));
	}
	headers.push(format!(
		"Subject: {}",
		strip_header_breaks(input.subject.unwrap_or(""))
	));
	headers.push(format!("Date: {}", utc_string()));
	headers.push(format!(
		"Message-ID: <spam-scan-{}@reloop.sh>",
		Utc::now().timestamp_millis()
	));
	headers.push("MIME-Version: 1.0".to_string());

	let text = input.text.unwrap_or("");
	let html = input.html.unwrap_or("");
	let mut lines = headers;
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
		return lines.join("\r\n");
	}
	lines.extend([
		format!(
			"Content-Type: {}; charset=utf-8",
			if html.is_empty() {
				"text/plain"
			} else {
				"text/html"
			}
		),
		String::new(),
		if html.is_empty() { text } else { html }.to_string(),
		String::new(),
	]);
	lines.join("\r\n")
}

/// JS `Number(value)` for a JSON value.
fn json_number(value: &Value) -> f64 {
	match value {
		Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
		Value::String(s) => js_number(s),
		Value::Bool(b) => f64::from(u8::from(*b)),
		Value::Null => 0.0,
		Value::Array(items) => match items.as_slice() {
			[] => 0.0,
			[only] => match only {
				Value::Array(_) | Value::Object(_) => f64::NAN,
				Value::Null => 0.0,
				Value::String(s) => js_number(s),
				other => json_number(other),
			},
			_ => f64::NAN,
		},
		Value::Object(_) => f64::NAN,
	}
}

/// `Object.entries(data.symbols ?? {})` mapped to `{ name, score }`.
fn symbol_entries(symbols: Option<&Value>) -> Vec<RspamdSymbol> {
	let score_of = |s: &Value| match s {
		// `Number(s?.score ?? 0)`.
		Value::Object(map) => match map.get("score") {
			None | Some(Value::Null) => 0.0,
			Some(v) => json_number(v),
		},
		_ => 0.0,
	};
	match symbols {
		Some(Value::Object(map)) => map
			.iter()
			.map(|(name, s)| RspamdSymbol {
				name: name.clone(),
				score: score_of(s),
			})
			.collect(),
		Some(Value::Array(items)) => items
			.iter()
			.enumerate()
			.map(|(i, s)| RspamdSymbol {
				name: i.to_string(),
				score: score_of(s),
			})
			.collect(),
		_ => Vec::new(),
	}
}

/// Parses a `/checkv2` reply; `None` unless `score` is a number.
fn parse_rspamd_reply(data: &Value) -> Option<RspamdResult> {
	let Value::Object(data) = data else {
		return None;
	};
	let score = match data.get("score") {
		Some(Value::Number(n)) => n.as_f64()?,
		_ => return None,
	};
	let mut symbols: Vec<RspamdSymbol> = symbol_entries(data.get("symbols"))
		.into_iter()
		.filter(|s| s.score > 0.0)
		.collect();
	// Stable, highest first, like `Array.prototype.sort`.
	symbols.sort_by(|a, b| {
		b.score
			.partial_cmp(&a.score)
			.unwrap_or(std::cmp::Ordering::Equal)
	});
	symbols.truncate(MAX_SYMBOLS);
	Some(RspamdResult {
		score,
		action: match data.get("action") {
			Some(Value::String(action)) => action.clone(),
			_ => "no action".to_string(),
		},
		symbols,
	})
}

/// `scanWithRspamd`: POST a message to Rspamd `/checkv2`. `None` on any
/// failure.
pub async fn scan_with_rspamd(
	message: &str,
	organization_id: Option<&str>,
	from: Option<&str>,
	deps: SpamCheckDeps<'_>,
) -> Option<RspamdResult> {
	let url = match deps.rspamd_url {
		None => outbound_rspamd_url(),
		Some(url) => url.map(str::to_string),
	}?;
	if url.is_empty() {
		return None;
	}

	let mut request = deps.client.post(&url).header("Content-Type", "text/plain");
	// User marks the message as authenticated submission, so Rspamd skips
	// inbound-only checks (SPF of our own relay IP, greylisting).
	if let Some(org) = organization_id.filter(|o| !o.is_empty()) {
		request = request.header("User", org);
	}
	let envelope_from = from
		.filter(|f| !f.is_empty())
		.map(bare_address)
		.unwrap_or_default();
	if !envelope_from.is_empty() {
		request = request.header("From", envelope_from);
	}

	let response = request
		.body(message.to_string())
		.timeout(Duration::from_millis(
			deps.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS),
		))
		.send()
		.await
		.ok()?;
	if !response.status().is_success() {
		return None;
	}
	let data: Value = response.json().await.ok()?;
	parse_rspamd_reply(&data)
}

/// JS `toFixed(1)` (an exact half rounds away from zero; Rust's `{:.1}`
/// rounds it to even).
fn to_fixed_1(value: f64) -> String {
	if value == 0.0 {
		return "0.0".to_string();
	}
	let quarter = value.abs() * 4.0;
	if quarter.is_finite() && quarter.fract() == 0.0 && quarter % 2.0 == 1.0 {
		let rounded = ((value.abs() * 10.0).floor() + 1.0) / 10.0;
		let sign = if value < 0.0 { "-" } else { "" };
		return format!("{sign}{rounded:.1}");
	}
	format!("{value:.1}")
}

/// `combineSpamVerdict`: pure merge of internal + Rspamd signals.
pub fn combine_spam_verdict(
	internal: &OutboundAbuseScore,
	rspamd: Option<&RspamdResult>,
	thresholds: SpamThresholds,
) -> (SpamVerdict, SpamSeverity, Vec<String>) {
	let mut reasons = internal.reasons.clone();
	let rspamd_score = rspamd.map(|r| r.score);
	let rspamd_blocks = rspamd_score.is_some_and(|s| s >= thresholds.rspamd_block);
	let rspamd_flags = rspamd_score.is_some_and(|s| s >= thresholds.rspamd_flag);

	if let Some(rspamd) = rspamd
		&& rspamd_flags
	{
		reasons.push(format!("rspamd_score:{}", to_fixed_1(rspamd.score)));
		reasons.extend(
			rspamd
				.symbols
				.iter()
				.take(5)
				.map(|s| format!("rspamd:{}", s.name)),
		);
	}

	if internal.severity == OutboundAbuseSeverity::High || rspamd_blocks {
		return (SpamVerdict::Block, OutboundAbuseSeverity::High, reasons);
	}
	if internal.severity == OutboundAbuseSeverity::Medium || rspamd_flags {
		return (SpamVerdict::Flag, OutboundAbuseSeverity::Medium, reasons);
	}
	(SpamVerdict::Allow, OutboundAbuseSeverity::None, Vec::new())
}

/// Evidence codes for parts of a message only its sender controls (user
/// content echoed into a notification can't add a form or change From).
const SENDER_SIGNALS: &[&str] = &[
	"credential_form",
	"external_form",
	"lookalike_from",
	"brand_spoof",
];

/// Folds link reputation into the internal score: a listing raises it to
/// high (strong evidence only with a sender-controlled phishing signal,
/// see the module docs), an "abused legit" listing to at least medium.
fn apply_link_verdict(
	internal: &mut OutboundAbuseScore,
	links: crate::link_reputation::LinkVerdict,
) {
	let corroborated = internal
		.evidence
		.iter()
		.any(|e| SENDER_SIGNALS.contains(&e.as_str()));
	internal.evidence.extend(links.evidence);
	let raised = if links.strong || links.listed {
		if links.strong && corroborated {
			internal.strong_evidence = true;
		}
		OutboundAbuseSeverity::High
	} else if links.weak {
		OutboundAbuseSeverity::Medium
	} else {
		return;
	};
	internal.severity = internal.severity.max(raised);
	for reason in links.reasons {
		if !internal.reasons.contains(&reason) {
			internal.reasons.push(reason);
		}
	}
}

/// `checkOutboundSpam`.
pub async fn check_outbound_spam(
	input: &SpamCheckInput<'_>,
	deps: SpamCheckDeps<'_>,
) -> SpamCheckResult {
	let mut internal = score_outbound_abuse(&AbuseInput {
		from: input.header_from.filter(|f| !f.is_empty()).or(input.from),
		to: input.to.clone(),
		cc: input.cc.clone(),
		bcc: input.bcc.clone(),
		subject: input.subject,
		text: input.text,
		html: input.html,
	});
	if internal.strong_evidence {
		// The phishing analysis always scores this high; keep it so.
		internal.severity = OutboundAbuseSeverity::High;
	}

	// Already a hard block: skip the Rspamd round-trip (link reputation
	// still runs, it decides whether the evidence is strong).
	let skip_rspamd = internal.severity == OutboundAbuseSeverity::High;
	let rspamd = async {
		if skip_rspamd {
			return None;
		}
		let message = match input.raw_message.filter(|m| !m.is_empty()) {
			Some(raw) => raw.to_string(),
			None => build_scan_message(input),
		};
		scan_with_rspamd(&message, input.organization_id, input.from, deps).await
	};
	let links = async {
		if internal.offsite_sites.is_empty() && internal.offsite_urls.is_empty() {
			return crate::link_reputation::LinkVerdict::default();
		}
		// Built on first use (DNS resolver config, env keys).
		let reputation: &LinkReputation = match deps.link_reputation {
			Some(reputation) => reputation,
			None => LinkReputation::global(),
		};
		reputation
			.check(deps.client, &internal.offsite_sites, &internal.offsite_urls)
			.await
	};
	let (rspamd, links) = tokio::join!(rspamd, links);
	apply_link_verdict(&mut internal, links);

	let (verdict, severity, reasons) =
		combine_spam_verdict(&internal, rspamd.as_ref(), *SPAM_THRESHOLDS);
	SpamCheckResult {
		verdict,
		severity,
		reasons,
		strong_evidence: internal.strong_evidence,
		evidence: internal.evidence.clone(),
		urls: internal.urls.clone(),
		internal,
		rspamd,
	}
}

/// Ported from `packages/db/test/spam-check.test.ts`.
#[cfg(test)]
mod tests {
	use std::sync::{Arc, Mutex};

	use tokio::{
		io::{AsyncReadExt, AsyncWriteExt},
		net::TcpListener,
	};

	use super::*;

	fn clean() -> OutboundAbuseScore {
		OutboundAbuseScore::clean()
	}

	const THRESHOLDS: SpamThresholds = SpamThresholds {
		rspamd_block: 15.0,
		rspamd_flag: 6.0,
	};

	fn rspamd(score: f64, action: &str, symbols: &[(&str, f64)]) -> RspamdResult {
		RspamdResult {
			score,
			action: action.into(),
			symbols: symbols
				.iter()
				.map(|(name, score)| RspamdSymbol {
					name: name.to_string(),
					score: *score,
				})
				.collect(),
		}
	}

	/// What the fake Rspamd received: (head, body).
	type Calls = Arc<Mutex<Vec<(String, String)>>>;

	/// A one-route HTTP server answering every request with `response`.
	async fn fake_rspamd(response: Value, status: u16) -> (String, Calls) {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let addr = listener.local_addr().unwrap();
		let calls: Calls = Arc::default();
		let recorded = calls.clone();
		tokio::spawn(async move {
			loop {
				let Ok((mut socket, _)) = listener.accept().await else {
					return;
				};
				let mut buf = Vec::new();
				let mut chunk = [0u8; 4096];
				let (head, body) = loop {
					let n = socket.read(&mut chunk).await.unwrap_or(0);
					if n == 0 {
						break (String::from_utf8_lossy(&buf).to_string(), String::new());
					}
					buf.extend_from_slice(&chunk[..n]);
					let text = String::from_utf8_lossy(&buf).to_string();
					if let Some(split) = text.find("\r\n\r\n") {
						let head = text[..split].to_string();
						let length = head
							.lines()
							.find_map(|l| {
								let (k, v) = l.split_once(':')?;
								k.eq_ignore_ascii_case("content-length")
									.then(|| v.trim().parse::<usize>().ok())?
							})
							.unwrap_or(0);
						if buf.len() >= split + 4 + length {
							break (head, text[split + 4..split + 4 + length].to_string());
						}
					}
				};
				recorded.lock().unwrap().push((head, body));
				let payload = response.to_string();
				let reply = format!(
					"HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
					payload.len()
				);
				let _ = socket.write_all(reply.as_bytes()).await;
				let _ = socket.shutdown().await;
			}
		});
		(format!("http://{addr}/checkv2"), calls)
	}

	fn header(head: &str, name: &str) -> Option<String> {
		head.lines().find_map(|l| {
			let (k, v) = l.split_once(':')?;
			k.eq_ignore_ascii_case(name).then(|| v.trim().to_string())
		})
	}

	#[test]
	fn clean_internal_plus_low_rspamd_is_allowed() {
		let v = combine_spam_verdict(&clean(), Some(&rspamd(2.0, "no action", &[])), THRESHOLDS);
		assert_eq!(v, (SpamVerdict::Allow, OutboundAbuseSeverity::None, vec![]));
	}

	#[test]
	fn rspamd_at_the_block_threshold_blocks() {
		let r = rspamd(15.0, "reject", &[("PH_SURBL_MULTI", 7.5)]);
		let (verdict, severity, reasons) = combine_spam_verdict(&clean(), Some(&r), THRESHOLDS);
		assert_eq!(verdict, SpamVerdict::Block);
		assert_eq!(severity, OutboundAbuseSeverity::High);
		assert!(reasons.contains(&"rspamd_score:15.0".to_string()));
		assert!(reasons.contains(&"rspamd:PH_SURBL_MULTI".to_string()));
	}

	#[test]
	fn rspamd_at_the_flag_threshold_flags() {
		let (verdict, severity, _) =
			combine_spam_verdict(&clean(), Some(&rspamd(7.0, "add header", &[])), THRESHOLDS);
		assert_eq!(verdict, SpamVerdict::Flag);
		assert_eq!(severity, OutboundAbuseSeverity::Medium);
	}

	#[test]
	fn internal_high_blocks_even_when_rspamd_is_unreachable() {
		let internal = OutboundAbuseScore {
			severity: OutboundAbuseSeverity::High,
			reasons: vec!["sms_gateway".into()],
			..OutboundAbuseScore::clean()
		};
		let (verdict, _, reasons) = combine_spam_verdict(&internal, None, THRESHOLDS);
		assert_eq!(verdict, SpamVerdict::Block);
		assert_eq!(reasons, vec!["sms_gateway".to_string()]);
	}

	#[test]
	fn internal_medium_flags_when_rspamd_is_unreachable() {
		let internal = OutboundAbuseScore {
			severity: OutboundAbuseSeverity::Medium,
			reasons: vec!["bulk_recipients".into()],
			..OutboundAbuseScore::clean()
		};
		assert_eq!(
			combine_spam_verdict(&internal, None, THRESHOLDS).0,
			SpamVerdict::Flag
		);
	}

	#[test]
	fn to_fixed_matches_js() {
		assert_eq!(to_fixed_1(15.0), "15.0");
		assert_eq!(to_fixed_1(0.25), "0.3");
		assert_eq!(to_fixed_1(0.15), "0.1");
		assert_eq!(to_fixed_1(6.75), "6.8");
		assert_eq!(to_fixed_1(9.26), "9.3");
		assert_eq!(to_fixed_1(-0.0), "0.0");
	}

	#[test]
	fn multipart_when_both_parts_exist_no_bcc_header_no_header_injection() {
		let msg = build_scan_message(&SpamCheckInput {
			from: Some("Acme <billing@acme.com>"),
			to: vec!["a@x.com", "b@y.com"],
			bcc: vec!["secret@z.com"],
			subject: Some("Hi\r\nBcc: injected@evil.com"),
			text: Some("hello"),
			html: Some("<p>hello</p>"),
			..Default::default()
		});
		assert!(msg.contains("To: a@x.com, b@y.com"));
		assert!(msg.contains("multipart/alternative"));
		assert!(msg.contains("Message-ID: <"));
		assert!(!msg.contains("secret@z.com"));
		assert!(!msg.split("\r\n").any(|l| l.starts_with("Bcc:")));
		assert!(msg.contains("Subject: Hi Bcc: injected@evil.com"));
	}

	#[test]
	fn single_part_when_only_html() {
		let msg = build_scan_message(&SpamCheckInput {
			from: Some("a@b.com"),
			to: vec!["c@d.com"],
			html: Some("<b>x</b>"),
			..Default::default()
		});
		assert!(msg.contains("Content-Type: text/html; charset=utf-8"));
		assert!(!msg.contains("multipart"));
		assert!(msg.ends_with("<b>x</b>\r\n"));
	}

	#[test]
	fn date_header_is_js_utc_string() {
		let s = utc_string();
		assert!(s.ends_with(" GMT"), "{s}");
		assert_eq!(s.len(), "Tue, 16 Dec 2026 10:00:00 GMT".len());
	}

	#[test]
	fn bare_address_takes_the_angle_part() {
		assert_eq!(bare_address("Acme <billing@acme.com>"), "billing@acme.com");
		assert_eq!(bare_address(" a@b.com "), "a@b.com");
		assert_eq!(bare_address("x <> <c@d.com>"), "c@d.com");
	}

	#[tokio::test]
	async fn parses_score_and_keeps_only_positive_symbols_highest_first() {
		let (url, calls) = fake_rspamd(
			serde_json::json!({
				"score": 9.2,
				"action": "add header",
				"symbols": {
					"MIME_GOOD": { "score": -0.1 },
					"BAYES_SPAM": { "score": 5.1 },
					"FUZZY_DENIED": { "score": 4 },
				},
			}),
			200,
		)
		.await;
		let client = reqwest::Client::new();
		let r = scan_with_rspamd(
			"raw",
			Some("org_1"),
			Some("Acme <billing@acme.com>"),
			SpamCheckDeps {
				client: &client,
				rspamd_url: Some(Some(&url)),
				timeout_ms: None,
				link_reputation: None,
			},
		)
		.await
		.unwrap();
		assert_eq!(r.score, 9.2);
		assert_eq!(
			r.symbols
				.iter()
				.map(|s| s.name.as_str())
				.collect::<Vec<_>>(),
			vec!["BAYES_SPAM", "FUZZY_DENIED"]
		);
		let calls = calls.lock().unwrap();
		let (head, body) = &calls[0];
		assert_eq!(header(head, "user").as_deref(), Some("org_1"));
		assert_eq!(header(head, "from").as_deref(), Some("billing@acme.com"));
		assert_eq!(header(head, "content-type").as_deref(), Some("text/plain"));
		assert_eq!(body, "raw");
	}

	#[tokio::test]
	async fn fails_open_on_http_error_network_error_or_disabled_url() {
		let client = reqwest::Client::new();
		let (url, _) = fake_rspamd(serde_json::json!({}), 500).await;
		let deps = |url| SpamCheckDeps {
			client: &client,
			rspamd_url: Some(url),
			timeout_ms: None,
			link_reputation: None,
		};
		assert!(
			scan_with_rspamd("raw", None, None, deps(Some(&url)))
				.await
				.is_none()
		);

		// Nothing listens on port 9 (discard) locally: connection refused.
		assert!(
			scan_with_rspamd("raw", None, None, deps(Some("http://127.0.0.1:9/checkv2")))
				.await
				.is_none()
		);

		assert!(
			scan_with_rspamd("raw", None, None, deps(None))
				.await
				.is_none()
		);
	}

	#[tokio::test]
	async fn skips_rspamd_when_the_internal_scorer_already_blocks() {
		let (url, calls) = fake_rspamd(
			serde_json::json!({ "score": 0, "action": "no action", "symbols": {} }),
			200,
		)
		.await;
		let client = reqwest::Client::new();
		let r = check_outbound_spam(
			&SpamCheckInput {
				from: Some("a@b.com"),
				to: vec!["4317342009@mms.mb.telus.com"],
				subject: Some("hi"),
				text: Some("hi"),
				..Default::default()
			},
			SpamCheckDeps {
				client: &client,
				rspamd_url: Some(Some(&url)),
				timeout_ms: None,
				link_reputation: None,
			},
		)
		.await;
		assert_eq!(r.verdict, SpamVerdict::Block);
		assert!(r.rspamd.is_none());
		assert!(calls.lock().unwrap().is_empty());
	}

	#[tokio::test]
	async fn scans_raw_message_as_is_when_provided() {
		let (url, calls) = fake_rspamd(
			serde_json::json!({ "score": 20, "action": "reject", "symbols": {} }),
			200,
		)
		.await;
		let client = reqwest::Client::new();
		let r = check_outbound_spam(
			&SpamCheckInput {
				from: Some("a@b.com"),
				to: vec!["c@d.com"],
				subject: Some("x"),
				text: Some("x"),
				raw_message: Some("RAW-MIME"),
				..Default::default()
			},
			SpamCheckDeps {
				client: &client,
				rspamd_url: Some(Some(&url)),
				timeout_ms: None,
				link_reputation: None,
			},
		)
		.await;
		assert_eq!(calls.lock().unwrap()[0].1, "RAW-MIME");
		assert_eq!(r.verdict, SpamVerdict::Block);
	}

	#[test]
	fn reply_parsing_matches_js() {
		assert!(parse_rspamd_reply(&serde_json::json!({ "score": "9" })).is_none());
		assert!(parse_rspamd_reply(&serde_json::json!([1])).is_none());
		let r = parse_rspamd_reply(&serde_json::json!({
			"score": 1, "action": 5, "symbols": { "A": { "score": "2" }, "B": null, "C": { "score": true } }
		}))
		.unwrap();
		assert_eq!(r.action, "no action");
		assert_eq!(
			r.symbols,
			vec![
				RspamdSymbol {
					name: "A".into(),
					score: 2.0
				},
				RspamdSymbol {
					name: "C".into(),
					score: 1.0
				},
			]
		);
	}

	#[test]
	fn js_number_parses_env_values() {
		assert_eq!(js_number("15"), 15.0);
		assert_eq!(js_number(" 6.5 "), 6.5);
		assert_eq!(js_number(""), 0.0);
		assert!(js_number("abc").is_nan());
		assert_eq!(js_number("0x10"), 16.0);
	}

	fn phish_listing() -> crate::link_reputation::LinkVerdict {
		crate::link_reputation::LinkVerdict {
			evidence: vec!["dbl_link:evil.xyz:phish".into()],
			strong: true,
			listed: false,
			weak: false,
			reasons: vec!["phish:dbl_link".into()],
		}
	}

	#[test]
	fn link_listings_raise_the_score() {
		// A listed link alone (user content echoed into a notification)
		// blocks the message but is not strong evidence.
		let mut internal = clean();
		apply_link_verdict(&mut internal, phish_listing());
		assert_eq!(internal.severity, OutboundAbuseSeverity::High);
		assert!(!internal.strong_evidence);
		assert_eq!(internal.reasons, vec!["phish:dbl_link".to_string()]);
		assert_eq!(
			combine_spam_verdict(&internal, None, THRESHOLDS).0,
			SpamVerdict::Block
		);

		// With a sender-controlled signal it is.
		let mut spoofed = OutboundAbuseScore {
			evidence: vec!["brand_spoof".into()],
			..clean()
		};
		apply_link_verdict(&mut spoofed, phish_listing());
		assert!(spoofed.strong_evidence);
		// User-reachable signals (phrases, look-alike links) are not enough.
		let mut lure = OutboundAbuseScore {
			evidence: vec![
				"phrase:verify_account".into(),
				"lookalike_link:paypa1.com".into(),
			],
			..clean()
		};
		apply_link_verdict(&mut lure, phish_listing());
		assert!(!lure.strong_evidence);

		// A spam listing blocks, never strong.
		let mut spam = OutboundAbuseScore {
			evidence: vec!["credential_form".into()],
			..clean()
		};
		apply_link_verdict(
			&mut spam,
			crate::link_reputation::LinkVerdict {
				evidence: vec!["dbl_link:spammy.biz:spam".into()],
				strong: false,
				listed: true,
				weak: false,
				reasons: vec!["phish:dbl_link".into()],
			},
		);
		assert_eq!(spam.severity, OutboundAbuseSeverity::High);
		assert!(!spam.strong_evidence);

		let mut weak = clean();
		apply_link_verdict(
			&mut weak,
			crate::link_reputation::LinkVerdict {
				evidence: vec!["dbl_link:site.org:abused_phish".into()],
				strong: false,
				listed: false,
				weak: true,
				reasons: vec!["phish:dbl_abused_link".into()],
			},
		);
		assert_eq!(weak.severity, OutboundAbuseSeverity::Medium);
		assert!(!weak.strong_evidence);

		let mut nothing = clean();
		apply_link_verdict(&mut nothing, crate::link_reputation::LinkVerdict::default());
		assert_eq!(nothing, clean());
	}

	#[tokio::test]
	async fn a_safe_browsing_match_blocks_and_is_strong_only_with_a_sender_signal() {
		let (url, _) = fake_rspamd(
			serde_json::json!({ "score": 0, "action": "no action", "symbols": {} }),
			200,
		)
		.await;
		let (sb, _) = fake_rspamd(
			serde_json::json!({ "matches": [{
				"threatType": "MALWARE",
				"threat": { "url": "https://evil.example.net/x" }
			}]}),
			200,
		)
		.await;
		let reputation = LinkReputation::safe_browsing_only("k", &sb);
		let client = reqwest::Client::new();
		let check = |from: &'static str| {
			let client = client.clone();
			let url = url.clone();
			let reputation = &reputation;
			async move {
				check_outbound_spam(
					&SpamCheckInput {
						from: Some(from),
						to: vec!["c@d.com"],
						subject: Some("Update"),
						text: Some(
							"Get it at https://evil.example.net/x?t=secret and https://acme.com/",
						),
						..Default::default()
					},
					SpamCheckDeps {
						client: &client,
						rspamd_url: Some(Some(&url)),
						timeout_ms: None,
						link_reputation: Some(reputation),
					},
				)
				.await
			}
		};
		// The listed link could be user content: blocked, not strong.
		let r = check("Acme <a@acme.com>").await;
		assert_eq!(r.verdict, SpamVerdict::Block);
		assert_eq!(r.severity, OutboundAbuseSeverity::High);
		assert!(!r.strong_evidence);
		assert!(r.reasons.contains(&"phish:safe_browsing".to_string()));
		assert!(
			r.evidence
				.contains(&"safe_browsing:evil.example.net:malware".to_string())
		);
		assert_eq!(
			r.urls,
			vec![
				"https://evil.example.net/x".to_string(),
				"https://acme.com/".to_string()
			]
		);
		// A brand-spoofing sender with the same link is strong.
		let r = check("PayPal Support <a@acme.com>").await;
		assert_eq!(r.verdict, SpamVerdict::Block);
		assert!(r.strong_evidence);
	}

	#[tokio::test]
	async fn clean_mail_with_links_is_allowed_when_reputation_is_clean() {
		let (url, _) = fake_rspamd(
			serde_json::json!({ "score": 1, "action": "no action", "symbols": {} }),
			200,
		)
		.await;
		let (sb, _) = fake_rspamd(serde_json::json!({}), 200).await;
		let reputation = LinkReputation::safe_browsing_only("k", &sb);
		let client = reqwest::Client::new();
		let r = check_outbound_spam(
			&SpamCheckInput {
				from: Some("Acme <no-reply@acme.com>"),
				to: vec!["c@d.com"],
				subject: Some("Reset your password"),
				html: Some(r#"<a href="https://acme.com/login/reset?t=1">Reset password</a> <a href="https://docs.other.org/">Help</a>"#),
				..Default::default()
			},
			SpamCheckDeps {
				client: &client,
				rspamd_url: Some(Some(&url)),
				timeout_ms: None,
				link_reputation: Some(&reputation),
			},
		)
		.await;
		assert_eq!(r.verdict, SpamVerdict::Allow);
		assert!(!r.strong_evidence);
		assert!(r.reasons.is_empty());
	}
}
