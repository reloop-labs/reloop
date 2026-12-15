//! `lib/outbound-guard.ts`: pre-send content security checks for all
//! outbound email, run before log creation or KumoMTA injection.
//!
//! Defences:
//!  1. Body size cap (HTML ≤ 512 KB, text ≤ 100 KB)
//!  2. Cyrillic / Arabic / non-Latin script detection in subject
//!  3. Display-name brand-spoof blocklist
//!  4. URL shortener + domain blocklist (blocks the lix.li / clck.ru attack pattern)
//!  5. Custom header CRLF injection guard + platform-reserved header blocklist
//!  6. Undeliverable recipient domain blocklist (example.com/org/net, .test/.invalid/.example/.localhost)
//!
//! Operators can tune behaviour with env vars, read as in TS:
//!  `ALLOW_NON_LATIN_SUBJECTS=true` → skip script detection (once)
//!  `ALLOW_NON_LATIN_SUBJECT_ORGS=org1,org2` → skip it for these orgs (per call)
//!  `BRAND_BLOCKLIST=name1,name2` → append to brand blocklist (once)
//!  `BLOCKED_DOMAINS=evil.com,...` → append to domain blocklist (once)
//!  `ALLOW_CROSS_DOMAIN_REPLY_TO=true` → skip the Reply-To check (once)
//!
//! JS string semantics kept: lengths are UTF-16 code units, `trim` is JS
//! `trim`, `\s` is JS `\s`, `\b` is ASCII-only, and the `i` flag folds
//! ASCII only for ASCII letters.

use std::{
	collections::HashSet,
	sync::{LazyLock, Mutex},
};

use regex::Regex;
use reloop_send::{
	psl::registrable_domain_with,
	template_vars::JsObject,
	undeliverable::{extract_recipient_domain, is_undeliverable_recipient_domain},
};
use reloop_service::ApiError;

use crate::{
	addressparser::{Address, addressparser},
	errors,
	js::{JS_WS, js_length, js_trim},
	models::{AttachmentInput, HeaderMap, OneOrMany},
};

/// What `runOutboundGuard` checks.
pub struct OutboundInput<'a> {
	pub organization_id: &'a str,
	pub from: &'a str,
	pub to: Option<&'a OneOrMany>,
	pub cc: Option<&'a OneOrMany>,
	pub bcc: Option<&'a OneOrMany>,
	pub subject: &'a str,
	pub html: Option<&'a str>,
	pub text: Option<&'a str>,
	pub headers: Option<&'a HeaderMap>,
	pub reply_to: Option<&'a OneOrMany>,
	pub attachments: Option<&'a [AttachmentInput]>,
}

fn env_is_true(name: &str) -> bool {
	std::env::var(name).is_ok_and(|v| v == "true")
}

/// `(process.env.X ?? "").split(",").map(s => s.trim().toLowerCase()).filter(Boolean)`.
fn env_list_lower(name: &str) -> Vec<String> {
	std::env::var(name)
		.unwrap_or_default()
		.split(',')
		.map(|s| js_trim(s).to_lowercase())
		.filter(|s| !s.is_empty())
		.collect()
}

/// JS `Math.round` for non-negative values.
fn js_round(value: f64) -> i64 {
	(value + 0.5).floor() as i64
}

// ─── 1. Body size cap ────────────────────────────────────────────────────

const MAX_HTML_BYTES: usize = 512_000; // 512 KB
const MAX_TEXT_BYTES: usize = 100_000; // 100 KB

/// `assertBodySize`.
pub fn assert_body_size(html: Option<&str>, text: Option<&str>) -> Result<(), ApiError> {
	if let Some(html) = html.filter(|h| !h.is_empty() && h.len() > MAX_HTML_BYTES) {
		let length = js_length(html);
		if length > MAX_HTML_BYTES {
			return Err(ApiError::new(400, "Email body too large")
				.why(format!(
					"HTML body exceeds the 512 KB limit (got {} KB)",
					js_round(length as f64 / 1024.0)
				))
				.fix("Reduce the size of your HTML content"));
		}
	}
	if let Some(text) = text.filter(|t| !t.is_empty() && t.len() > MAX_TEXT_BYTES) {
		let length = js_length(text);
		if length > MAX_TEXT_BYTES {
			return Err(ApiError::new(400, "Email body too large")
				.why(format!(
					"Plain-text body exceeds the 100 KB limit (got {} KB)",
					js_round(length as f64 / 1024.0)
				))
				.fix("Reduce the size of your plain-text content"));
		}
	}
	Ok(())
}

// ─── 2. Non-Latin script detection in subject ────────────────────────────

/// Script ranges that are statistically anomalous in outbound transactional
/// email from an English-language SaaS platform.
const SUSPICIOUS_SCRIPTS: &[(char, char, &str)] = &[
	('\u{0400}', '\u{04FF}', "Cyrillic"),
	('\u{0600}', '\u{06FF}', "Arabic"),
	('\u{0900}', '\u{097F}', "Devanagari"),
	('\u{4E00}', '\u{9FFF}', "CJK"),
	('\u{AC00}', '\u{D7AF}', "Hangul"),
	('\u{0E00}', '\u{0E7F}', "Thai"),
];

static ALLOW_NON_LATIN: LazyLock<bool> = LazyLock::new(|| env_is_true("ALLOW_NON_LATIN_SUBJECTS"));

/// `nonLatinSubjectOrgs`: re-parsed only when the env value changes.
static NON_LATIN_ORGS: Mutex<Option<(Option<String>, HashSet<String>)>> = Mutex::new(None);

fn non_latin_subject_orgs_contains(raw: Option<String>, organization_id: &str) -> bool {
	let mut cache = NON_LATIN_ORGS.lock().unwrap_or_else(|e| e.into_inner());
	let stale = cache.as_ref().is_none_or(|(cached, _)| *cached != raw);
	if stale {
		let set = parse_org_list(raw.as_deref());
		*cache = Some((raw, set));
	}
	cache
		.as_ref()
		.is_some_and(|(_, set)| set.contains(organization_id))
}

fn parse_org_list(raw: Option<&str>) -> HashSet<String> {
	raw.unwrap_or("")
		.split(',')
		.map(|id| js_trim(id).to_string())
		.filter(|id| !id.is_empty())
		.collect()
}

/// `assertSubjectScript`.
pub fn assert_subject_script(subject: &str, organization_id: Option<&str>) -> Result<(), ApiError> {
	if *ALLOW_NON_LATIN {
		return Ok(());
	}
	if let Some(org) = organization_id.filter(|o| !o.is_empty())
		&& non_latin_subject_orgs_contains(std::env::var("ALLOW_NON_LATIN_SUBJECT_ORGS").ok(), org)
	{
		return Ok(());
	}
	check_subject_script(subject)
}

/// The script scan itself (`SUSPICIOUS_SCRIPTS`, first match in list order).
fn check_subject_script(subject: &str) -> Result<(), ApiError> {
	for (start, end, name) in SUSPICIOUS_SCRIPTS {
		if subject.chars().any(|c| (*start..=*end).contains(&c)) {
			return Err(ApiError::new(400, "Suspicious email subject")
				.why(format!(
					"Subject contains {name}-script characters which are blocked on this platform"
				))
				.fix("Use only ASCII/Latin characters in the subject, or contact support to enable multilingual sends"));
		}
	}
	Ok(())
}

// ─── 3. Display-name brand-spoof blocklist ───────────────────────────────

const DEFAULT_BRANDS: &[&str] = &[
	// Payment / fintech
	"paypal",
	"stripe",
	"square",
	"venmo",
	"cashapp",
	"zelle",
	"mastercard",
	"visa",
	"american express",
	"amex",
	"binance",
	"coinbase",
	"kraken",
	// Russian-language targets (this attack)
	"yandex",
	"sberbank",
	"tinkoff",
	"vk",
	"gosuslugi",
	// Big tech
	"apple",
	"google",
	"microsoft",
	"amazon",
	"meta",
	"facebook",
	"instagram",
	"twitter",
	"whatsapp",
	// Banks
	"chase",
	"bank of america",
	"wells fargo",
	"citibank",
	"hsbc",
	"barclays",
	"halifax",
	"natwest",
	"santander",
	// E-commerce / logistics
	"ebay",
	"aliexpress",
	"fedex",
	"ups",
	"dhl",
	"usps",
	"royal mail",
	// Government / trust signals
	"irs",
	"hmrc",
	"gov.uk",
	// Generic words like "support", "billing" or "security" are deliberately
	// NOT here: senders legitimately use "Support <support@theirdomain.com>".
	// Spoofs such as "PayPal Support" are still caught by the brand itself.
];

struct Brand {
	name: String,
	/// `brand.replace(/[^a-z0-9]/g, "")`.
	label: String,
	/// `new RegExp(`\\b${escapeRegExp(brand)}\\b`, "i")`.
	pattern: Regex,
}

/// `BRAND_BLOCKLIST`: defaults plus `BRAND_BLOCKLIST` (read once).
static BRAND_BLOCKLIST: LazyLock<Vec<Brand>> = LazyLock::new(|| {
	DEFAULT_BRANDS
		.iter()
		.map(|b| b.to_string())
		.chain(env_list_lower("BRAND_BLOCKLIST"))
		.filter_map(|name| {
			let pattern = brand_pattern(&name)?;
			let label = name
				.chars()
				.filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
				.collect();
			Some(Brand {
				name,
				label,
				pattern,
			})
		})
		.collect()
});

/// A JS non-`u` regex `\b<brand>\b` with the `i` flag: `\b` is an ASCII
/// word boundary, ASCII letters match either case, and other characters
/// fold the way JS `toUpperCase` canonicalization does (never onto ASCII).
fn brand_pattern(brand: &str) -> Option<Regex> {
	let mut pattern = String::from(r"(?-u:\b)");
	for c in brand.chars() {
		if c.is_ascii_alphabetic() {
			pattern.push_str(&format!(
				"[{}{}]",
				c.to_ascii_lowercase(),
				c.to_ascii_uppercase()
			));
		} else if c.is_ascii() {
			pattern.push_str(&regex::escape(&c.to_string()));
		} else {
			let upper: Vec<char> = c.to_uppercase().collect();
			let lower: Vec<char> = c.to_lowercase().collect();
			let mut alts: Vec<char> = vec![c];
			for variant in [upper, lower] {
				if let [single] = variant[..]
					&& !single.is_ascii()
					&& !alts.contains(&single)
				{
					alts.push(single);
				}
			}
			pattern.push('[');
			for alt in alts {
				pattern.push_str(&regex::escape(&alt.to_string()));
			}
			pattern.push(']');
		}
	}
	pattern.push_str(r"(?-u:\b)");
	Regex::new(&pattern).ok()
}

static DISPLAY_NAME: LazyLock<Regex> = LazyLock::new(|| {
	// `/^(.+?)\s*<[^>]+>\s*$/`: `.` excludes JS line terminators.
	Regex::new(&format!(
		r"^([^\n\r\x{{2028}}\x{{2029}}]+?)[{JS_WS}]*<[^>]+>[{JS_WS}]*$"
	))
	.expect("valid regex")
});
static EDGE_QUOTES: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r#"^['"]+|['"]+$"#).expect("valid regex"));

fn extract_display_name(from: &str) -> String {
	let Some(name) = DISPLAY_NAME.captures(from).and_then(|c| c.get(1)) else {
		return String::new();
	};
	if name.as_str().is_empty() {
		return String::new();
	}
	EDGE_QUOTES
		.replace_all(js_trim(name.as_str()), "")
		.into_owned()
}

/// `assertDisplayNameNotSpoofed`.
pub fn assert_display_name_not_spoofed(from: &str) -> Result<(), ApiError> {
	let display_name = extract_display_name(from);
	if display_name.is_empty() {
		return Ok(()); // bare address — nothing to check
	}
	// A brand sending from its own (verified) domain is not a spoof.
	// Compare whole domain labels so "startups.io" doesn't whitelist "ups".
	let domain = extract_domain(from);
	let sender_labels: HashSet<&str> = domain.split(['.', '-']).filter(|l| !l.is_empty()).collect();

	for brand in BRAND_BLOCKLIST.iter() {
		if sender_labels.contains(brand.label.as_str()) {
			continue;
		}
		// Word-boundary match: "PayPal Support" is blocked, but
		// "pranavkp.me via Reloop" must NOT match brand "vk",
		// and "Pineapple Inc" must NOT match brand "apple".
		if brand.pattern.is_match(&display_name) {
			return Err(ApiError::new(400, "Sender display name not permitted")
				.why(format!(
					"The display name \"{display_name}\" resembles the protected brand \"{}\"",
					brand.name
				))
				.fix(
					"Use your own brand name in the From display name, not the name of a third-party service",
				));
		}
	}
	Ok(())
}

// ─── 3b. Exactly one From address ────────────────────────────────────────

/// Address-like tokens, e.g. inside a display name.
static ADDRESS_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(&format!(r#"[^{JS_WS}@<>"',;]+@[^{JS_WS}@<>"',;]+"#)).expect("valid regex")
});
static ANGLE_ADDRESS: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"<([^>]+)>").expect("valid regex"));

/// `assertSingleFromAddress`: `from` must name exactly one mailbox.
/// nodemailer parses the string itself, so "ceo@victim.com, Me
/// <me@mine.com>" would render both addresses in the From header while
/// domain verification, API-key scope and the envelope only see mine.com.
/// Groups and address-like display names ("ceo@victim.com <me@mine.com>")
/// are rejected for the same reason. A display name repeating the sender's
/// own address ("me@mine.com <me@mine.com>") is fine.
pub fn assert_single_from_address(from: &str) -> Result<(), ApiError> {
	let parsed = addressparser(from);
	let only = match parsed.as_slice() {
		[Address::Mailbox { name, address }] => Some((name, address)),
		_ => None,
	};
	let checked_raw = ANGLE_ADDRESS
		.captures(from)
		.and_then(|c| c.get(1))
		.map_or(from, |m| m.as_str());
	let checked = js_trim(checked_raw).to_lowercase();
	let ok = only.is_some_and(|(name, address)| {
		!address.is_empty()
			&& js_trim(address).to_lowercase() == checked
			&& ADDRESS_TOKEN
				.find_iter(name)
				.all(|token| token.as_str().to_lowercase() == checked)
	});
	if ok {
		Ok(())
	} else {
		Err(errors::multiple_from_addresses(from))
	}
}

// ─── 4. URL shortener + domain blocklist ─────────────────────────────────

/// Known URL-shortening / link-obfuscation services used by phishers.
const SHORTENER_DOMAINS: &[&str] = &[
	// This attack
	"lix.li",
	"clck.ru", // Yandex short links
	"vk.cc",
	// Common shorteners abused in phishing
	"bit.ly",
	"tinyurl.com",
	"t.co",
	"goo.gl",
	"ow.ly",
	"is.gd",
	"buff.ly",
	"rb.gy",
	"cutt.ly",
	"short.io",
	"tiny.cc",
	"t2m.io",
	"shorte.st",
	"adf.ly",
	"bc.vc",
	"q.gs",
	"viralurl.com",
	// Telegram redirect
	"t.me",
	"telegram.me",
];

/// `BLOCKED_DOMAINS` env (read once).
static BLOCKED_DOMAINS_SET: LazyLock<HashSet<String>> =
	LazyLock::new(|| env_list_lower("BLOCKED_DOMAINS").into_iter().collect());

/// `/https?:\/\/[^\s"'<>)\]]+/gi`.
static URL_RE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(&format!(r#"[hH][tT][tT][pP][sS]?://[^{JS_WS}"'<>)\]]+"#)).expect("valid regex")
});

/// `extractUrls`: all http(s) URLs in `content`.
pub fn extract_urls(content: &str) -> Vec<&str> {
	URL_RE.find_iter(content).map(|m| m.as_str()).collect()
}

/// `extractHostname`: `new URL(url).hostname`, lowercased, `www.` removed;
/// empty when the URL does not parse.
pub fn extract_hostname(url: &str) -> String {
	reqwest::Url::parse(url)
		.ok()
		.and_then(|u| u.host_str().map(str::to_lowercase))
		.map(|host| {
			host.strip_prefix("www.")
				.map(str::to_string)
				.unwrap_or(host)
		})
		.unwrap_or_default()
}

/// `assertUrlsNotBlocked`: no URL in the html or text body may point to a
/// known shortener or a blocklisted domain.
pub fn assert_urls_not_blocked(html: Option<&str>, text: Option<&str>) -> Result<(), ApiError> {
	let content = format!("{} {}", html.unwrap_or(""), text.unwrap_or(""));
	for url in extract_urls(&content) {
		let hostname = extract_hostname(url);
		if hostname.is_empty() {
			continue;
		}
		if SHORTENER_DOMAINS.contains(&hostname.as_str()) {
			return Err(ApiError::new(400, "Disallowed URL in email body")
				.why(format!(
					"The URL \"{url}\" uses a link-shortening service (\"{hostname}\") which is not permitted"
				))
				.fix("Replace shortened links with the full destination URL"));
		}
		if BLOCKED_DOMAINS_SET.contains(&hostname) {
			return Err(ApiError::new(400, "Disallowed URL in email body")
				.why(format!(
					"The URL \"{url}\" links to a blocked domain (\"{hostname}\")"
				))
				.fix("Remove links to this domain from your email content"));
		}
	}
	Ok(())
}

// ─── 5. Custom header sanitization ───────────────────────────────────────

/// Platform-reserved headers that callers must not override.
const BLOCKED_HEADERS: &[&str] = &[
	"x-api-key",
	"x-reloop-tls-mode",
	"x-email-log-id",
	"x-org-id",
	"x-domain-id",
	"x-internal-secret",
	"x-user-id",
	"x-organization-id",
	"authentication-results",
	"dkim-signature",
	"received",
	"return-path",
	"message-id",
	"date",
	"mime-version",
];

/// Address-bearing headers. nodemailer only replaces a header whose option
/// (`from`, `replyTo`, ...) is set, so a custom `Reply-To` or `Sender` would
/// reach the recipient and skip the From-domain, Reply-To-domain and API-key
/// scope checks. List-* headers stay allowed (they carry URIs).
const ADDRESS_HEADERS: &[&str] = &[
	"from",
	"sender",
	"reply-to",
	"to",
	"cc",
	"bcc",
	"disposition-notification-to",
	"return-receipt-to",
	"errors-to",
];

fn is_reserved_header(lower: &str) -> bool {
	BLOCKED_HEADERS.contains(&lower)
		|| ADDRESS_HEADERS.contains(&lower)
		// Resent-From, Resent-Sender, ... (RFC 5322 section 3.6.6).
		|| lower.starts_with("resent-")
		// Routing headers read by KumoMTA or other Reloop services.
		|| lower.starts_with("x-reloop-")
}

/// RFC 5322 field-name: printable ASCII except space and colon
/// (`/^[!-9;-~]+$/`).
fn is_field_name(name: &str) -> bool {
	!name.is_empty() && name.bytes().all(|b| matches!(b, b'!'..=b'9' | b';'..=b'~'))
}

/// `sanitizeCustomHeaders`: entries in `Object.entries` order, names
/// trimmed; the result keeps JS object key order.
pub fn sanitize_custom_headers(headers: Option<&HeaderMap>) -> Result<HeaderMap, ApiError> {
	let Some(headers) = headers else {
		return Ok(HeaderMap::default());
	};
	let entries: JsObject = headers.iter().collect();
	let mut safe = JsObject::new();
	for (raw_name, raw_value) in entries.iter() {
		let name = js_trim(raw_name);
		let lower = name.to_lowercase();

		if !is_field_name(name) {
			return Err(ApiError::new(400, "Invalid custom header")
				.why(format!(
					"The header name \"{raw_name}\" contains characters that are not allowed in a header name"
				))
				.fix(
					"Use header names made of printable ASCII characters without spaces or colons",
				));
		}

		if is_reserved_header(&lower) {
			let fix = if ADDRESS_HEADERS.contains(&lower.as_str()) {
				format!(
					"Remove \"{raw_name}\" from your custom headers object and use the from, reply_to, to, cc or bcc fields instead"
				)
			} else {
				format!("Remove \"{raw_name}\" from your custom headers object")
			};
			return Err(ApiError::new(400, "Disallowed custom header")
				.why(format!(
					"The header \"{raw_name}\" is reserved for platform use"
				))
				.fix(fix));
		}

		if raw_value.contains(['\r', '\n']) {
			return Err(ApiError::new(400, "Invalid custom header")
				.why(format!(
					"The header \"{raw_name}\" contains illegal CR/LF characters"
				))
				.fix("Remove newline characters from all header names and values"));
		}

		safe.set(name, raw_value.clone());
	}
	Ok(HeaderMap(safe.iter().cloned().collect()))
}

// ─── 6. Undeliverable recipient domains ──────────────────────────────────

/// `assertRecipientsDeliverable`: recipient domains that can never receive
/// mail (RFC 2606 example.com / example.org / example.net, plus .test /
/// .invalid / .example / .localhost) are rejected before any log, quota or
/// KumoMTA work.
pub fn assert_recipients_deliverable(
	to: Option<&OneOrMany>,
	cc: Option<&OneOrMany>,
	bcc: Option<&OneOrMany>,
) -> Result<(), ApiError> {
	for group in [to, cc, bcc] {
		let list = group.map_or(&[][..], OneOrMany::as_slice);
		for recipient in list {
			let domain = extract_recipient_domain(recipient);
			if !domain.is_empty() && is_undeliverable_recipient_domain(&domain) {
				return Err(ApiError::new(
					400,
					format!("Recipient domain \"{domain}\" is not deliverable"),
				)
				.why(format!(
					"Email was not sent. \"{recipient}\" uses \"{domain}\", which never accepts mail (reserved for documentation/testing) and delivery would always fail"
				))
				.fix("Send to a real mailbox domain instead. Replace example.com / example.org / example.net and .test / .invalid / .example / .localhost recipients"));
			}
		}
	}
	Ok(())
}

// ─── Composite guard ─────────────────────────────────────────────────────

/// `runOutboundGuard`: every check in TS order; returns the sanitized
/// custom headers (`sanitizedHeaders`, `{}` when none were sent).
pub fn run_outbound_guard(input: OutboundInput<'_>) -> Result<HeaderMap, ApiError> {
	assert_single_from_address(input.from)?;
	assert_recipients_deliverable(input.to, input.cc, input.bcc)?;
	assert_body_size(input.html, input.text)?;
	assert_subject_script(input.subject, Some(input.organization_id))?;
	assert_display_name_not_spoofed(input.from)?;
	assert_urls_not_blocked(input.html, input.text)?;
	assert_reply_to_valid(input.from, input.reply_to)?;
	assert_attachments_allowed(input.attachments)?;
	sanitize_custom_headers(input.headers)
}

// ─── GAP 4: Reply-To domain validation ───────────────────────────────────

/// `ALLOW_CROSS_DOMAIN_REPLY_TO` (read once).
static ALLOW_CROSS_DOMAIN_REPLY_TO: LazyLock<bool> =
	LazyLock::new(|| env_is_true("ALLOW_CROSS_DOMAIN_REPLY_TO"));

static ANGLE_BARE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"<([^<>]+)>").expect("valid regex"));

/// `extractDomain`: the part after the last `@` of the (angle) address,
/// trimmed and lowercased; empty without an `@`.
fn extract_domain(address: &str) -> String {
	let bare = ANGLE_BARE
		.captures(address)
		.and_then(|c| c.get(1))
		.map_or(address, |m| m.as_str());
	match bare.rfind('@') {
		Some(at) => js_trim(&bare[at + 1..]).to_lowercase(),
		None => String::new(),
	}
}

/// `registrableDomain`: send.example.com → example.com. Private PSL
/// suffixes (github.io, workers.dev, ...) stay separate.
fn registrable_domain(domain: &str) -> String {
	registrable_domain_with(domain, true).unwrap_or_else(|| domain.to_string())
}

/// `assertReplyToValid`: Reply-To must share the From address's registrable
/// domain, or be omitted.
pub fn assert_reply_to_valid(from: &str, reply_to: Option<&OneOrMany>) -> Result<(), ApiError> {
	assert_reply_to_valid_with(from, reply_to, *ALLOW_CROSS_DOMAIN_REPLY_TO)
}

fn assert_reply_to_valid_with(
	from: &str,
	reply_to: Option<&OneOrMany>,
	allow_cross_domain: bool,
) -> Result<(), ApiError> {
	// `!replyTo`: undefined and "" skip the check.
	let Some(reply_to) = reply_to.filter(|r| !matches!(r, OneOrMany::One(s) if s.is_empty()))
	else {
		return Ok(());
	};
	if allow_cross_domain {
		return Ok(());
	}

	let from_domain = extract_domain(from);
	if from_domain.is_empty() {
		return Ok(()); // can't determine from domain, skip
	}
	let from_root = registrable_domain(&from_domain);

	for rt in reply_to.as_slice() {
		let rt_domain = extract_domain(rt);
		if rt_domain.is_empty() {
			return Err(ApiError::new(400, "Invalid Reply-To address")
				.why(format!("\"{rt}\" is not a valid email address"))
				.fix("Provide a properly formatted email address in reply_to"));
		}
		if rt_domain != from_domain && registrable_domain(&rt_domain) != from_root {
			return Err(ApiError::new(400, "Reply-To domain mismatch")
				.why(format!(
					"Reply-To \"{rt}\" uses domain \"{rt_domain}\" which is not under the From domain \"{from_root}\""
				))
				.fix(format!(
					"Use a Reply-To address on \"{from_root}\" or one of its subdomains, or remove reply_to entirely. Contact support if you need cross-domain reply routing."
				)));
		}
	}
	Ok(())
}

// ─── GAP 7: Attachment extension + MIME-type blocklist ───────────────────

/// File extensions blocked as email attachments.
const BLOCKED_EXTENSIONS: &[&str] = &[
	// Executables
	".exe", ".com", ".bat", ".cmd", ".msi", ".msp", // Scripts
	".js", ".jse", ".vbs", ".vbe", ".ps1", ".ps2", ".psm1", ".psd1", ".sh", ".bash", ".zsh",
	".fish", ".py", ".rb", ".pl", ".php", // Shortcuts / launchers
	".lnk", ".url", ".scf", ".pif", // Archives that could wrap any of the above
	".iso", ".img", ".dmg", // Java
	".jar", ".jnlp", // HTA / web executables
	".hta", ".htm", ".html", // blocked in attachment context
	// Macro-enabled Office (plain .docx/.xlsx/.pptx are allowed)
	".doc", ".xls", ".ppt", ".docm", ".xlsm", ".pptm", ".xlam", ".xltm",
];

/// MIME types blocked regardless of filename extension. Compared against
/// the lowercased type, as in TS, so the three mixed-case `macroEnabled`
/// entries never match (the `.docm`/`.xlsm`/`.pptm` extensions still do).
const BLOCKED_MIME_TYPES: &[&str] = &[
	"application/x-msdownload",
	"application/x-executable",
	"application/x-msdos-program",
	"application/x-bat",
	"application/x-sh",
	"application/x-shellscript",
	"application/vnd.ms-excel.sheet.macroEnabled.12",
	"application/vnd.ms-word.document.macroEnabled.12",
	"application/vnd.ms-powerpoint.presentation.macroEnabled.12",
	"application/java-archive",
	"application/x-java-archive",
	"text/javascript",
	"application/javascript",
	"application/x-javascript",
];

/// `assertAttachmentsAllowed`.
pub fn assert_attachments_allowed(attachments: Option<&[AttachmentInput]>) -> Result<(), ApiError> {
	let Some(attachments) = attachments.filter(|a| !a.is_empty()) else {
		return Ok(());
	};
	for att in attachments {
		// Check by MIME type
		if let Some(content_type) = att.content_type.as_deref().filter(|c| !c.is_empty()) {
			let lowered = content_type.to_lowercase();
			let mime = js_trim(lowered.split(';').next().unwrap_or(""));
			if BLOCKED_MIME_TYPES.contains(&mime) {
				return Err(ApiError::new(400, "Attachment type not permitted")
					.why(format!(
						"Attachments with MIME type \"{content_type}\" are blocked for security reasons"
					))
					.fix(
						"Remove the attachment or convert it to a permitted format (PDF, PNG, JPEG, CSV, etc.)",
					));
			}
		}

		// Check by file extension
		if let Some(filename) = att.filename.as_deref().filter(|f| !f.is_empty()) {
			let lower = filename.to_lowercase();
			// `lower.slice(lower.lastIndexOf("."))`; without a dot that is the
			// last character, which is never a blocked extension.
			if let Some(dot) = lower.rfind('.') {
				let ext = &lower[dot..];
				if BLOCKED_EXTENSIONS.contains(&ext) {
					return Err(ApiError::new(400, "Attachment type not permitted")
						.why(format!(
							"Files with extension \"{ext}\" are blocked for security reasons (filename: \"{filename}\")"
						))
						.fix(
							"Remove the attachment or convert it to a permitted format (PDF, PNG, JPEG, CSV, etc.)",
						));
				}
			}
		}
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn one(s: &str) -> OneOrMany {
		OneOrMany::One(s.into())
	}

	fn many(items: &[&str]) -> OneOrMany {
		OneOrMany::Many(items.iter().map(|s| s.to_string()).collect())
	}

	fn headers(entries: &[(&str, &str)]) -> HeaderMap {
		HeaderMap(
			entries
				.iter()
				.map(|(k, v)| (k.to_string(), v.to_string()))
				.collect(),
		)
	}

	fn guard_with(from: &str, hdrs: Option<&HeaderMap>) -> Result<HeaderMap, ApiError> {
		let to = one("customer@customer.org");
		run_outbound_guard(OutboundInput {
			organization_id: "org_test",
			from,
			to: Some(&to),
			cc: None,
			bcc: None,
			subject: "Hello",
			html: None,
			text: Some("Hi"),
			headers: hdrs,
			reply_to: None,
			attachments: None,
		})
	}

	#[test]
	fn extract_hostname_matches_url_hostname() {
		assert_eq!(extract_hostname("https://www.Bit.ly/x?y=1"), "bit.ly");
		assert_eq!(extract_hostname("http://t.me:8080/a"), "t.me");
		assert_eq!(extract_hostname("not a url"), "");
		assert_eq!(extract_hostname("https://wwwx.com"), "wwwx.com");
	}

	// ── outbound-guard.test.ts: assertReplyToValid ──

	#[test]
	fn reply_to_allows_same_parent_and_sibling_domains() {
		let ok = |from: &str, rt: &OneOrMany| assert_reply_to_valid_with(from, Some(rt), false);
		assert!(ok("hi@example.com", &one("support@example.com")).is_ok());
		assert!(ok("Acme <hi@mail.example.com>", &one("support@example.com")).is_ok());
		assert!(
			ok(
				"hi@send.example.com",
				&many(&["a@example.com", "b@help.example.com"])
			)
			.is_ok()
		);
		assert!(ok("hi@mail.example.co.uk", &one("support@example.co.uk")).is_ok());
	}

	#[test]
	fn reply_to_blocks_a_different_registrable_domain() {
		let err = assert_reply_to_valid_with(
			"hi@mail.example.com",
			Some(&one("support@other.com")),
			false,
		)
		.unwrap_err();
		assert_eq!(err.body.message, "Reply-To domain mismatch");
		assert_eq!(
			err.body.why.as_deref(),
			Some(
				"Reply-To \"support@other.com\" uses domain \"other.com\" which is not under the From domain \"example.com\""
			)
		);
		assert!(
			assert_reply_to_valid_with(
				"hi@example.co.uk",
				Some(&one("support@other.co.uk")),
				false
			)
			.is_err()
		);
	}

	#[test]
	fn reply_to_keeps_private_suffixes_apart() {
		assert!(
			assert_reply_to_valid_with(
				"hi@alice.github.io",
				Some(&one("support@bob.github.io")),
				false
			)
			.is_err()
		);
	}

	#[test]
	fn reply_to_rejects_an_invalid_address() {
		let err = assert_reply_to_valid_with("hi@example.com", Some(&one("not-an-email")), false)
			.unwrap_err();
		assert_eq!(err.status.as_u16(), 400);
		assert_eq!(err.body.message, "Invalid Reply-To address");
	}

	#[test]
	fn reply_to_skips_when_empty_or_allowed() {
		assert!(assert_reply_to_valid_with("hi@example.com", Some(&one("")), false).is_ok());
		assert!(assert_reply_to_valid_with("hi@example.com", None, false).is_ok());
		assert!(
			assert_reply_to_valid_with("hi@example.com", Some(&one("x@other.com")), true).is_ok()
		);
	}

	// ── outbound-guard.test.ts: assertDisplayNameNotSpoofed ──

	#[test]
	fn display_name_allows_generic_role_names() {
		for name in ["Support", "Excaliclaw Support", "Billing", "Security Team"] {
			assert!(
				assert_display_name_not_spoofed(&format!("{name} <support@excaliclaw.com>"))
					.is_ok(),
				"{name}"
			);
		}
	}

	#[test]
	fn display_name_blocks_brand_impersonation() {
		let err =
			assert_display_name_not_spoofed("PayPal Support <help@excaliclaw.com>").unwrap_err();
		assert_eq!(err.body.message, "Sender display name not permitted");
		assert_eq!(
			err.body.why.as_deref(),
			Some("The display name \"PayPal Support\" resembles the protected brand \"paypal\"")
		);
		assert!(assert_display_name_not_spoofed("UPS <track@startups.io>").is_err());
	}

	#[test]
	fn display_name_allows_a_brand_on_its_own_domain() {
		assert!(assert_display_name_not_spoofed("Stripe <notify@stripe.com>").is_ok());
		assert!(
			assert_display_name_not_spoofed("Bank of America <a@mail.bankofamerica.com>").is_ok()
		);
	}

	#[test]
	fn display_name_uses_word_boundaries() {
		assert!(assert_display_name_not_spoofed("pranavkp.me via Reloop <a@x.com>").is_ok());
		assert!(assert_display_name_not_spoofed("Pineapple Inc <a@x.com>").is_ok());
		assert!(assert_display_name_not_spoofed("\"Apple\" <a@x.com>").is_err());
		// The JS `i` flag (no `u`) does not fold U+212A KELVIN SIGN onto "k".
		assert!(assert_display_name_not_spoofed("\u{212A}raken <a@x.com>").is_ok());
		assert!(assert_display_name_not_spoofed("a@x.com").is_ok());
	}

	// ── non-latin-subject-orgs.test.ts ──

	const CJK_SUBJECT: &str = "BeaComm - 登录验证码";

	#[test]
	fn allowlisted_orgs_can_send_non_latin_subjects() {
		let raw = Some(" org_allowed , org_other ".to_string());
		assert!(non_latin_subject_orgs_contains(raw.clone(), "org_allowed"));
		assert!(non_latin_subject_orgs_contains(raw.clone(), "org_other"));
		assert!(!non_latin_subject_orgs_contains(raw.clone(), "org_blocked"));
		assert!(!non_latin_subject_orgs_contains(raw, "ORG_ALLOWED"));
		assert!(!non_latin_subject_orgs_contains(None, "org_allowed"));
	}

	#[test]
	fn other_orgs_are_blocked_on_non_latin_subjects() {
		let err = check_subject_script(CJK_SUBJECT).unwrap_err();
		assert_eq!(err.body.message, "Suspicious email subject");
		assert_eq!(
			err.body.why.as_deref(),
			Some("Subject contains CJK-script characters which are blocked on this platform")
		);
		assert!(assert_subject_script(CJK_SUBJECT, None).is_err());
		assert!(check_subject_script("Привет").is_err());
	}

	#[test]
	fn latin_subjects_are_unaffected() {
		assert!(assert_subject_script("Your code", Some("org_blocked")).is_ok());
	}

	// ── sender-spoofing.test.ts (guard half) ──

	#[test]
	fn rejects_address_bearing_custom_headers() {
		for name in [
			"Reply-To",
			"reply-to",
			"Sender",
			"From",
			"To",
			"Cc",
			"Bcc",
			"Resent-From",
			"Resent-Sender",
			"Return-Path",
			"Disposition-Notification-To",
			"X-Reloop-Api-Key-Id",
			" Reply-To ",
		] {
			let err = sanitize_custom_headers(Some(&headers(&[(name, "attacker@bank.com")])))
				.unwrap_err();
			assert_eq!(err.body.message, "Disallowed custom header", "{name:?}");
		}
	}

	#[test]
	fn rejects_header_names_that_smuggle_a_colon_or_whitespace() {
		for name in ["Reply-To:", "Reply-To :", "X Foo", "Reply-To\t"] {
			assert!(
				sanitize_custom_headers(Some(&headers(&[(name, "x@bank.com")]))).is_err(),
				"{name:?}"
			);
		}
	}

	#[test]
	fn keeps_ordinary_and_list_headers() {
		let input = headers(&[
			("X-Campaign", "spring"),
			("List-Unsubscribe", "<https://mine.com/u/1>"),
			("List-Unsubscribe-Post", "List-Unsubscribe=One-Click"),
			("In-Reply-To", "<a@mine.com>"),
		]);
		assert_eq!(sanitize_custom_headers(Some(&input)).unwrap(), input);
		assert_eq!(sanitize_custom_headers(None).unwrap(), HeaderMap::default());
	}

	#[test]
	fn sanitized_headers_follow_js_object_order() {
		let input = headers(&[("X-B", "1"), ("42", "n"), (" X-B ", "2"), ("7", "m")]);
		assert_eq!(
			sanitize_custom_headers(Some(&input)).unwrap(),
			headers(&[("7", "m"), ("42", "n"), ("X-B", "2")])
		);
	}

	#[test]
	fn rejects_crlf_in_header_values() {
		let err =
			sanitize_custom_headers(Some(&headers(&[("X-A", "a\r\nBcc: x@y.z")]))).unwrap_err();
		assert_eq!(err.body.message, "Invalid custom header");
	}

	#[test]
	fn a_custom_reply_to_is_rejected_by_the_guard() {
		assert!(
			guard_with(
				"Me <me@mine.com>",
				Some(&headers(&[("Reply-To", "attacker@bank.com")]))
			)
			.is_err()
		);
	}

	#[test]
	fn from_must_be_exactly_one_address() {
		for from in [
			"ceo@victim.com, Me <me@mine.com>",
			"Me <me@mine.com>, ceo@victim.com",
			"ceo@victim.com <me@mine.com>",
			"\"ceo@victim.com\" <me@mine.com>",
			"Team: ceo@victim.com, me@mine.com;",
			"Me <me@mine.com> <ceo@victim.com>",
		] {
			let err = assert_single_from_address(from).unwrap_err();
			assert_eq!(err.status.as_u16(), 400, "{from:?}");
			assert_eq!(err.body.message, "Invalid sender address");
			assert!(guard_with(from, None).is_err(), "{from:?}");
		}
	}

	#[test]
	fn accepts_single_from_addresses() {
		for from in [
			"me@mine.com",
			"Me <me@mine.com>",
			"\"Doe, John\" <me@mine.com>",
			"me@mine.com <me@mine.com>",
			"Team @ Mine <me@mine.com>",
		] {
			assert!(assert_single_from_address(from).is_ok(), "{from:?}");
			assert!(guard_with(from, None).is_ok(), "{from:?}");
		}
	}

	// ── the remaining checks ──

	#[test]
	fn body_size_counts_utf16_units_and_rounds_like_js() {
		assert!(assert_body_size(Some(&"a".repeat(512_000)), None).is_ok());
		let err = assert_body_size(Some(&"a".repeat(512_001)), None).unwrap_err();
		assert_eq!(
			err.body.why.as_deref(),
			Some("HTML body exceeds the 512 KB limit (got 500 KB)")
		);
		// 3 bytes in UTF-8, 1 unit in UTF-16.
		assert!(assert_body_size(Some(&"€".repeat(200_000)), None).is_ok());
		let err = assert_body_size(None, Some(&"a".repeat(100_352))).unwrap_err();
		assert_eq!(
			err.body.why.as_deref(),
			Some("Plain-text body exceeds the 100 KB limit (got 98 KB)")
		);
	}

	#[test]
	fn undeliverable_recipients_are_rejected() {
		let to = many(&["ok@real.org", "Bob <bob@example.com>"]);
		let err = assert_recipients_deliverable(Some(&to), None, None).unwrap_err();
		assert_eq!(
			err.body.message,
			"Recipient domain \"example.com\" is not deliverable"
		);
		assert_eq!(
			err.body.why.as_deref(),
			Some(
				"Email was not sent. \"Bob <bob@example.com>\" uses \"example.com\", which never accepts mail (reserved for documentation/testing) and delivery would always fail"
			)
		);
		assert!(assert_recipients_deliverable(Some(&one("a@x.test")), None, None).is_err());
		assert!(
			assert_recipients_deliverable(Some(&one("a@real.org")), Some(&one("")), None).is_ok()
		);
	}

	#[test]
	fn shortener_urls_are_blocked() {
		let err = assert_urls_not_blocked(Some("<a href=\"https://bit.ly/abc\">x</a>"), None)
			.unwrap_err();
		assert_eq!(err.body.message, "Disallowed URL in email body");
		assert_eq!(
			err.body.why.as_deref(),
			Some(
				"The URL \"https://bit.ly/abc\" uses a link-shortening service (\"bit.ly\") which is not permitted"
			)
		);
		assert!(assert_urls_not_blocked(None, Some("go HTTP://WWW.T.ME/x")).is_err());
		assert!(assert_urls_not_blocked(Some("https://example.org/a"), Some("http://")).is_ok());
	}

	#[test]
	fn blocked_attachments() {
		let att = |filename: Option<&str>, ct: Option<&str>| AttachmentInput {
			filename: filename.map(Into::into),
			content_type: ct.map(Into::into),
			..Default::default()
		};
		let err =
			assert_attachments_allowed(Some(&[att(Some("Invoice.PDF.exe"), None)])).unwrap_err();
		assert_eq!(
			err.body.why.as_deref(),
			Some(
				"Files with extension \".exe\" are blocked for security reasons (filename: \"Invoice.PDF.exe\")"
			)
		);
		let err =
			assert_attachments_allowed(Some(&[att(None, Some("Text/JavaScript; charset=utf-8"))]))
				.unwrap_err();
		assert_eq!(
			err.body.why.as_deref(),
			Some(
				"Attachments with MIME type \"Text/JavaScript; charset=utf-8\" are blocked for security reasons"
			)
		);
		// Lowercased lookup against mixed-case entries: as in TS, no match.
		assert!(
			assert_attachments_allowed(Some(&[att(
				Some("a.bin"),
				Some("application/vnd.ms-excel.sheet.macroEnabled.12")
			)]))
			.is_ok()
		);
		assert!(
			assert_attachments_allowed(Some(&[att(Some("report.pdf"), Some("application/pdf"))]))
				.is_ok()
		);
		assert!(assert_attachments_allowed(Some(&[att(Some("noext"), None)])).is_ok());
	}

	/// Outcomes of `assertSingleFromAddress` and `assertDisplayNameNotSpoofed`
	/// recorded from the TS module (`why`, or "ok").
	const TS_FROM_CASES: &str = r##"{"me@mine.com":["ok","ok"],"Me <me@mine.com>":["ok","ok"],"\"Doe, John\" <me@mine.com>":["ok","ok"],"a(b)c <me@mine.com>":["ok","ok"],"(Comment) me@mine.com":["The 'from' field must contain exactly one address, but '(Comment) me@mine.com' contains a list, a group or an address in the display name","ok"],"Me <ME@Mine.com>":["ok","ok"],"Me < me@mine.com >":["ok","ok"],"me@mine.com (Me)":["The 'from' field must contain exactly one address, but 'me@mine.com (Me)' contains a list, a group or an address in the display name","ok"],"\"a\\\"b\" <me@mine.com>":["ok","ok"],"Me; <me@mine.com>":["The 'from' field must contain exactly one address, but 'Me; <me@mine.com>' contains a list, a group or an address in the display name","ok"],"x@y.com x@y.com <x@y.com>":["ok","ok"],"Me x@y.com":["The 'from' field must contain exactly one address, but 'Me x@y.com' contains a list, a group or an address in the display name","ok"],"<me@mine.com>":["ok","ok"],"Me <me@mine.com":["The 'from' field must contain exactly one address, but 'Me <me@mine.com' contains a list, a group or an address in the display name","ok"],"Me>> <me@mine.com>":["ok","ok"],"Apple Support <a@x.com>":["ok","The display name \"Apple Support\" resembles the protected brand \"apple\""],"\"PayPal\" <a@paypal.co.uk>":["ok","ok"],"Gov.uk <a@x.com>":["ok","The display name \"Gov.uk\" resembles the protected brand \"gov.uk\""],"gov uk <a@x.com>":["ok","ok"],"Amex-team <a@x.com>":["ok","The display name \"Amex-team\" resembles the protected brand \"amex\""],"Vk <a@vk.com>":["ok","ok"],"Ups <a@ups-mail.com>":["ok","ok"],"Visa\n <a@x.com>":["ok","The display name \"Visa\" resembles the protected brand \"visa\""]," 'Stripe' <a@x.com>":["ok","The display name \"Stripe\" resembles the protected brand \"stripe\""],"My@Visa <a@x.com>":["The 'from' field must contain exactly one address, but 'My@Visa <a@x.com>' contains a list, a group or an address in the display name","The display name \"My@Visa\" resembles the protected brand \"visa\""]}"##;

	#[test]
	fn from_checks_match_recorded_ts_outcomes() {
		let cases: serde_json::Map<String, serde_json::Value> =
			serde_json::from_str(TS_FROM_CASES).unwrap();
		let outcome = |r: Result<(), ApiError>| match r {
			Ok(()) => "ok".to_string(),
			Err(e) => e.body.why.unwrap_or(e.body.message),
		};
		for (from, expected) in cases {
			let actual = serde_json::json!([
				outcome(assert_single_from_address(&from)),
				outcome(assert_display_name_not_spoofed(&from)),
			]);
			assert_eq!(actual, expected, "{from:?}");
		}
	}
}
