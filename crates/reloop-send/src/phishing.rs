//! Phishing heuristics for outbound mail, shared by the mail API and SMTP
//! (log-incoming) through [`crate::outbound_abuse::score_outbound_abuse`].
//! Pure: no DB or network (link reputation is [`crate::link_reputation`]).
//!
//! Signals:
//! - **credential form**: a `<form>` with password, card number / CVV,
//!   seed-phrase / private-key or SSN inputs (`credential_form`); a form
//!   posting to another site is a weaker `external_form`.
//! - **link text mismatch**: the visible text of a link is itself a URL or
//!   domain, and the link goes to a site with another owner
//!   (`link_text_mismatch`). Brand short links (`amzn.to`, `lnkd.in`),
//!   country sites (`amazon.co.uk`), click trackers and redirects that carry
//!   the shown site in their query are the same owner.
//! - **look-alike hosts**: link hosts and the From domain that imitate a
//!   protected brand (`paypa1.com`, `paypal.com.evil.xyz`, punycode
//!   homoglyphs, `paypal-secure-login.com`): `lookalike_link:<host>`,
//!   `lookalike_from`. A brand token next to neutral words
//!   (`stripe-checkout-plugin.io`) or a dictionary word one letter away
//!   (`finance` / `binance`) is not one.
//! - **brand spoof**: the From display name names a protected brand the
//!   sender's domain does not belong to (`brand_spoof`). Brands that are
//!   also names or words (Chase, Apple, Outlook, Stripe) need a qualifier
//!   ("Chase Bank", "Apple Support").
//! - **phrases**: account-takeover lures ("verify your account", "unusual
//!   sign-in activity", ...). Only counted when the message links to a site
//!   other than the sender's own registrable domain and the usual social /
//!   app-store footer links.
//!
//! Legitimate transactional mail (password resets, invoices, login links)
//! links to the sender's own domain, so links to the sender's registrable
//! domain never count, and no link is flagged for words such as "login" in
//! it. Look-alike and brand signals on their own are evidence only; they
//! raise severity when combined with another signal.
//!
//! Links are read from the whole scanned body (up to [`MAX_SCAN_BYTES`]),
//! deduplicated by URL; the sites checked for reputation are capped per
//! site, not per URL, with suspicious ones first, so decoy links can't push
//! the real one out. A body larger than the scan limit is `scan_truncated`.
//!
//! The brand look-alike matcher is copied from the admin service's
//! `routes/spam/domain_risk.rs` (`findLookalikeBrand`), with punycode
//! labels decoded first and private PSL suffixes kept apart.

use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;

use crate::{outbound_abuse::OutboundAbuseSeverity, psl};

/// At most this many URLs are reported ([`PhishingAnalysis::urls`]) and
/// this many off-site sites checked for reputation.
pub const MAX_LINKS: usize = 50;
/// Links analysed per message (look-alikes, link text): bounds the work on
/// a message stuffed with anchors.
const MAX_LINKS_SCANNED: usize = 5_000;
/// At most this many look-alike hosts are reported.
const MAX_LOOKALIKE_HOSTS: usize = 10;
/// Bytes of HTML and of text scanned for links, forms and phrases. API
/// bodies are capped at 512 KB; SMTP messages can be larger, and the rest
/// of a larger body is not read (`scan_truncated`).
pub const MAX_SCAN_BYTES: usize = 2_000_000;
/// Longest URL kept in [`PhishingAnalysis::urls`].
const MAX_URL_CHARS: usize = 2_000;

// ─── Brand look-alikes (copied from admin `domain_risk.rs`) ──────────────

/// Brands phishers impersonate most. Compared after look-alike
/// normalisation.
pub const PROTECTED_BRANDS: &[&str] = &[
	"paypal",
	"apple",
	"icloud",
	"google",
	"gmail",
	"microsoft",
	"outlook",
	"office365",
	"amazon",
	"netflix",
	"facebook",
	"instagram",
	"whatsapp",
	"linkedin",
	"coinbase",
	"binance",
	"metamask",
	"stripe",
	"chase",
	"wellsfargo",
	"bankofamerica",
	"dhl",
	"fedex",
	"usps",
	"docusign",
	"dropbox",
	"reloop",
];

fn lookalike_char(c: char) -> char {
	match c {
		'0' => 'o',
		'1' => 'l',
		'3' => 'e',
		'4' => 'a',
		'5' => 's',
		'7' => 't',
		'8' => 'b',
		'9' => 'g',
		'@' => 'a',
		'$' => 's',
		// Cyrillic / Greek homoglyphs that survive punycode decoding.
		'\u{0430}' => 'a',
		'\u{0435}' => 'e',
		'\u{043E}' => 'o',
		'\u{0440}' => 'p',
		'\u{0441}' => 'c',
		'\u{0443}' => 'y',
		'\u{0445}' => 'x',
		'\u{0456}' => 'i',
		'\u{0458}' => 'j',
		'\u{03BF}' => 'o',
		'\u{03B1}' => 'a',
		other => other,
	}
}

static LURE_WORDS: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		"(secure|security|login|signin|verify|verification|account|support|update|billing|wallet|help|service|alert|auth)",
	)
	.expect("lure-word pattern compiles")
});

/// `normaliseLabel`: `"paypa1-secure-login"` → `"paypal"`.
pub fn normalise_label(label: &str) -> String {
	let lower = label.to_lowercase().replace("rn", "m").replace("vv", "w");
	let mapped: String = lower.chars().map(lookalike_char).collect();
	let stripped = LURE_WORDS.replace_all(&mapped, "");
	stripped
		.chars()
		.filter(|c| c.is_ascii_lowercase())
		.collect()
}

/// Edit distance over bytes (labels are `a-z` once normalised).
pub fn levenshtein(a: &str, b: &str) -> usize {
	if a == b {
		return 0;
	}
	let (a, b) = (a.as_bytes(), b.as_bytes());
	let mut prev: Vec<usize> = (0..=b.len()).collect();
	for i in 1..=a.len() {
		let mut diag = prev[0];
		prev[0] = i;
		for j in 1..=b.len() {
			let above = prev[j];
			prev[j] = (above + 1)
				.min(prev[j - 1] + 1)
				.min(diag + usize::from(a[i - 1] != b[j - 1]));
			diag = above;
		}
	}
	prev[b.len()]
}

/// JS `s.slice(0, -(n))` for `n > 0`, by characters.
fn drop_last_chars(s: &str, n: usize) -> &str {
	let count = s.chars().count();
	if n >= count {
		return "";
	}
	let end = s
		.char_indices()
		.nth(count - n)
		.map_or(s.len(), |(index, _)| index);
	&s[..end]
}

/// The registrable domain and the label left of its public suffix.
fn registrable_and_label(domain: &str, allow_private: bool) -> (String, String) {
	let registrable =
		psl::registrable_domain_with(domain, allow_private).unwrap_or_else(|| domain.to_string());
	let suffix = psl::public_suffix_with(domain, allow_private).unwrap_or_default();
	let label = if suffix.is_empty() {
		registrable.clone()
	} else {
		drop_last_chars(&registrable, suffix.chars().count() + 1).to_string()
	};
	(registrable, label)
}

/// `xn--` labels decoded to Unicode; other labels unchanged.
fn decode_label(label: &str) -> String {
	if label.to_ascii_lowercase().contains("xn--") {
		let (decoded, result) = idna::domain_to_unicode(label);
		if result.is_ok() {
			return decoded;
		}
	}
	label.to_string()
}

/// The brand a registrable label imitates (the core of
/// `findLookalikeBrand`). The brand's own label is not a look-alike.
fn lookalike_brand_for_label(raw_label: &str) -> Option<&'static str> {
	let raw: String = raw_label
		.to_lowercase()
		.chars()
		.filter(|c| c.is_ascii_lowercase())
		.collect();
	let label = normalise_label(raw_label);
	if label.is_empty() {
		return None;
	}
	for &brand in PROTECTED_BRANDS {
		if raw == brand {
			return None; // the real brand domain
		}
		// Short brands (dhl, usps) only match exactly to avoid false hits.
		if brand.len() <= 4 {
			if label == brand {
				return Some(brand);
			}
			continue;
		}
		if label == brand {
			return Some(brand);
		}
		// "paypal-invoices": substring only for longer brands, so
		// "appletreebakery" is not an Apple look-alike.
		if brand.len() >= 6 && label.contains(brand) {
			return Some(brand);
		}
		let max_distance = if brand.len() >= 8 { 2 } else { 1 };
		if levenshtein(&label, brand) <= max_distance {
			return Some(brand);
		}
	}
	None
}

/// `findLookalikeBrand`: the brand a domain imitates, if any. Only the
/// registrable label is compared, after punycode decoding.
pub fn find_lookalike_brand(domain: &str) -> Option<&'static str> {
	find_lookalike_brand_with(domain, false)
}

/// [`find_lookalike_brand`], optionally treating private PSL suffixes
/// (`github.io`) as suffixes, so `paypal-login.github.io` is compared on
/// `paypal-login`.
pub fn find_lookalike_brand_with(domain: &str, allow_private: bool) -> Option<&'static str> {
	let (_, label) = registrable_and_label(domain, allow_private);
	lookalike_brand_for_label(&decode_label(&label))
}

/// Sites the protected brands own besides `<brand>.<tld>` (CDNs, sign-in
/// and mail hosts). Never look-alikes.
const BRAND_OWNED_SITES: &[&str] = &[
	"amazonaws.com",
	"amazon-adsystem.com",
	"amazontrust.com",
	"media-amazon.com",
	"ssl-images-amazon.com",
	"googleusercontent.com",
	"googleapis.com",
	"googlemail.com",
	"googleblog.com",
	"googlesyndication.com",
	"googletagmanager.com",
	"google-analytics.com",
	"googlevideo.com",
	"microsoftonline.com",
	"microsoftstore.com",
	"microsoft365.com",
	"office365.com",
	"paypalobjects.com",
	"paypal-community.com",
	"paypal-prepaid.com",
	"dropboxusercontent.com",
	"dropboxstatic.com",
	"linkedinlearning.com",
	"netflixtechblog.com",
	"icloud-content.com",
	"applecard.com",
	"facebookmail.com",
	"whatsapp.net",
	"docusign.net",
	"stripe.network",
	"stripecdn.com",
	"coinbase-cloud.com",
	"metamask.io",
	"chasecdn.com",
	"wellsfargomedia.com",
	"bankofamerica-com.com",
	"fedexoffice.com",
];

/// The stricter matcher used for decisions on links and the From domain:
/// the brand itself (after normalisation), a hyphenated brand token
/// (`paypal-invoices`, `secure-paypa1-verify`), or a near miss of a long
/// brand (`micros0ft`, `faceb00k`, `linkedln`). Plain substrings
/// (`googleusercontent`) and near misses of short brands (`apply` vs
/// `apple`, `phase` vs `chase`) are not enough, and brand-owned sites
/// ([`BRAND_OWNED_SITES`]) never match.
fn strict_lookalike_brand(raw_label: &str, site: &str) -> Option<&'static str> {
	if BRAND_OWNED_SITES.contains(&site) {
		return None;
	}
	let raw: String = raw_label
		.to_lowercase()
		.chars()
		.filter(|c| c.is_ascii_lowercase())
		.collect();
	if PROTECTED_BRANDS.contains(&raw.as_str()) {
		return None; // the real brand domain
	}
	// Ordinary words a letter away from a brand (`finance` / `binance`,
	// `chasse` / `chase`), with or without lure words around them.
	if NEAR_BRAND_WORDS.contains(&raw.as_str()) {
		return None;
	}
	let label = normalise_label(raw_label);
	if NEAR_BRAND_WORDS.contains(&label.as_str()) {
		return None;
	}
	let tokens: Vec<&str> = raw_label
		.split(['-', '_'])
		.filter(|t| !t.is_empty())
		.collect();
	PROTECTED_BRANDS.iter().copied().find(|brand| {
		let brand_norm = normalise_label(brand);
		if label == brand_norm
			|| (!label.is_empty() && collapse_runs(&label) == collapse_runs(&brand_norm))
		{
			return true;
		}
		if tokens.len() > 1 && brand_token_with_lures(&tokens, &brand_norm) {
			return true;
		}
		// One typo away from a long brand, keeping its first letter
		// (`micros0ft`, `linkedln`): phishers keep the brand recognisable,
		// while `finance` vs `binance` is a different word.
		brand.len() >= 7
			&& !label.is_empty()
			&& label.as_bytes()[0] == brand_norm.as_bytes()[0]
			&& levenshtein(&label, &brand_norm) <= 1
	})
}

/// Words one edit (or a doubled letter) away from a protected brand that
/// are ordinary words or common names, so never look-alikes on their own.
const NEAR_BRAND_WORDS: &[&str] = &[
	"finance",
	"finances",
	"outlooks",
	"chasse",
	"chased",
	"chaser",
	"chases",
	"apples",
	"applet",
	"applets",
	"stripes",
	"striped",
	"striper",
	"amazons",
	"dropboxes",
	"gmails",
];

/// Words that turn a brand token into a phishing host when every other
/// token of the label is one of them (`paypal-secure-login`,
/// `apple-id-support`, `amazon-prime-renewal`). A neutral token
/// (`stripe-checkout-plugin`, `apple-cart`, `outlook-india`) is no match.
const LURE_TOKENS: &[&str] = &[
	"login",
	"logon",
	"signin",
	"secure",
	"security",
	"verify",
	"verification",
	"validate",
	"confirm",
	"confirmation",
	"support",
	"billing",
	"account",
	"update",
	"id",
	"wallet",
	"service",
	"help",
	"helpdesk",
	"alert",
	"auth",
	"recovery",
	"recover",
	"unlock",
	"restore",
	"refund",
	"payment",
	"pay",
	"invoice",
	"resolution",
	"center",
	"centre",
	"renewal",
	"renew",
	"prime",
	"delivery",
	"tracking",
	"parcel",
	"shipment",
	"notice",
	"notification",
	"team",
	"customer",
	"care",
	"online",
	"portal",
	"web",
	"my",
	"case",
	"claim",
	"limited",
	"access",
	"safety",
	"protect",
	"protection",
	"review",
	"official",
	"connect",
	"mail",
	"webmail",
	"bank",
	"banking",
	"app",
	"dapp",
	"sync",
	"reward",
	"rewards",
	"airdrop",
	"gift",
	"giveaway",
	"bonus",
	"promo",
];

/// Whether `tokens` (the hyphen / underscore parts of a label) are the
/// brand plus only lure words or digits.
fn brand_token_with_lures(tokens: &[&str], brand_norm: &str) -> bool {
	let mut brand_seen = false;
	for token in tokens {
		let lower = token.to_lowercase();
		if !brand_seen && normalise_label(&lower) == brand_norm {
			brand_seen = true;
			continue;
		}
		let singular = lower.strip_suffix('s').unwrap_or(&lower);
		let lure = LURE_TOKENS.contains(&lower.as_str())
			|| LURE_TOKENS.contains(&singular)
			|| lower.chars().all(|c| c.is_ascii_digit());
		if !lure {
			return false;
		}
	}
	brand_seen
}

/// Runs of one letter collapsed (`gooogle` → `gogle`), so doubled-letter
/// typosquats match.
fn collapse_runs(label: &str) -> String {
	let mut out = String::with_capacity(label.len());
	for c in label.chars() {
		if !out.ends_with(c) {
			out.push(c);
		}
	}
	out
}

fn is_cyrillic_or_greek(c: char) -> bool {
	matches!(c, '\u{0370}'..='\u{03FF}' | '\u{0400}'..='\u{04FF}')
}

/// A punycode label mixing Latin letters with Cyrillic or Greek ones
/// (`xn--pypal-4ve` = "pаypal"): an IDN homograph. Whole-Cyrillic labels
/// (Russian domains) are fine.
pub fn has_mixed_script_label(host: &str) -> bool {
	host.split('.')
		.filter(|label| label.to_ascii_lowercase().starts_with("xn--"))
		.map(decode_label)
		.any(|label| {
			label.chars().any(|c| c.is_ascii_alphabetic())
				&& label.chars().any(is_cyrillic_or_greek)
		})
}

/// Labels that read as a TLD after a brand label (`paypal.com.evil.xyz`).
const TLD_LIKE: &[&str] = &["com", "net", "org", "co", "io", "us", "uk", "de", "app"];

/// Whether a host imitates a protected brand: an IDN homograph, a strict
/// brand look-alike, or a brand domain in its subdomain.
pub fn lookalike_host(host: &str) -> bool {
	let host = host.trim_end_matches('.').to_lowercase();
	let (registrable, label) = registrable_and_label(&host, true);
	if has_mixed_script_label(&host)
		|| strict_lookalike_brand(&decode_label(&label), &registrable).is_some()
	{
		return true;
	}
	// `paypal.com.secure-login.xyz`: a brand domain spelled out in the
	// subdomain of an unrelated site.
	let Some(prefix) = host
		.strip_suffix(registrable.as_str())
		.and_then(|p| p.strip_suffix('.'))
	else {
		return false;
	};
	let labels: Vec<&str> = prefix.split('.').collect();
	labels
		.windows(2)
		.any(|pair| PROTECTED_BRANDS.contains(&pair[0]) && TLD_LIKE.contains(&pair[1]))
}

// ─── Link extraction ──────────────────────────────────────────────────────

/// One link in the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
	pub url: String,
	/// Lowercase host as the URL parser reads it (punycode for IDNs).
	pub host: String,
	/// The anchor's visible text (HTML links only).
	pub text: Option<String>,
}

static ANCHOR_RE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r#"(?is)<a\b[^>]*?\bhref\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))[^>]*>(.*?)</a\s*>"#,
	)
	.expect("valid anchor regex")
});
static BARE_URL_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r#"(?i)https?://[^\s"'<>)\]]+"#).expect("valid url regex"));
static TAG_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").expect("valid tag regex"));
static WS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("valid ws regex"));
static ENTITY_RE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"&(?:#([0-9]{1,7})|#[xX]([0-9a-fA-F]{1,6})|([a-zA-Z]{2,6}));")
		.expect("valid entity regex")
});

/// The common HTML entities (named ones that matter for URLs and text).
pub fn decode_entities(value: &str) -> String {
	if !value.contains('&') {
		return value.to_string();
	}
	ENTITY_RE
		.replace_all(value, |caps: &regex::Captures<'_>| {
			let decoded = if let Some(dec) = caps.get(1) {
				dec.as_str().parse::<u32>().ok().and_then(char::from_u32)
			} else if let Some(hex) = caps.get(2) {
				u32::from_str_radix(hex.as_str(), 16)
					.ok()
					.and_then(char::from_u32)
			} else {
				match caps
					.get(3)
					.map(|m| m.as_str().to_ascii_lowercase())
					.as_deref()
				{
					Some("amp") => Some('&'),
					Some("lt") => Some('<'),
					Some("gt") => Some('>'),
					Some("quot") => Some('"'),
					Some("apos") => Some('\''),
					Some("nbsp") => Some(' '),
					Some("period") => Some('.'),
					Some("sol") => Some('/'),
					Some("colon") => Some(':'),
					_ => None,
				}
			};
			decoded.map_or_else(|| caps[0].to_string(), |c| c.to_string())
		})
		.into_owned()
}

/// Tags removed, entities decoded, whitespace collapsed.
pub fn strip_tags(html: &str) -> String {
	let without = TAG_RE.replace_all(html, " ");
	let decoded = decode_entities(&without);
	WS_RE.replace_all(decoded.trim(), " ").into_owned()
}

/// The lowercase host of an http(s) URL; `None` for other schemes, IPs
/// stay as written.
pub fn url_host(url: &str) -> Option<String> {
	let parsed = reqwest::Url::parse(url.trim()).ok()?;
	if !matches!(parsed.scheme(), "http" | "https") {
		return None;
	}
	let host = parsed.host_str()?.trim_end_matches('.').to_lowercase();
	(!host.is_empty()).then_some(host)
}

/// Prefix of `value` that fits in `max` bytes on a char boundary.
fn clip(value: &str, max: usize) -> &str {
	if value.len() <= max {
		return value;
	}
	let mut end = max;
	while !value.is_char_boundary(end) {
		end -= 1;
	}
	&value[..end]
}

/// `scheme://host/path` of an http(s) URL: no credentials, query or
/// fragment (those carry tokens). What is stored and sent to Safe Browsing.
pub fn redact_url(url: &str) -> Option<String> {
	let mut parsed = reqwest::Url::parse(url.trim()).ok()?;
	if !matches!(parsed.scheme(), "http" | "https") {
		return None;
	}
	parsed.set_query(None);
	parsed.set_fragment(None);
	let _ = parsed.set_username("");
	let _ = parsed.set_password(None);
	Some(parsed.to_string())
}

/// Every http(s) link in the HTML (anchors with their text, then bare URLs)
/// and the text part, deduplicated by URL, at most [`MAX_LINKS_SCANNED`].
pub fn extract_links(html: Option<&str>, text: Option<&str>) -> Vec<Link> {
	let html = clip(html.unwrap_or(""), MAX_SCAN_BYTES);
	let text = clip(text.unwrap_or(""), MAX_SCAN_BYTES);
	let mut seen: HashSet<String> = HashSet::new();
	let mut links = Vec::new();
	let mut push = |url: String, text: Option<String>, links: &mut Vec<Link>| {
		if links.len() >= MAX_LINKS_SCANNED {
			return;
		}
		let Some(host) = url_host(&url) else {
			return;
		};
		let url: String = url.chars().take(MAX_URL_CHARS).collect();
		if seen.insert(url.clone()) {
			links.push(Link { url, host, text });
		} else if let Some(text) = text
			&& let Some(existing) = links.iter_mut().find(|l| l.url == url && l.text.is_none())
		{
			existing.text = Some(text);
		}
	};
	for caps in ANCHOR_RE.captures_iter(html) {
		let href = caps
			.get(1)
			.or_else(|| caps.get(2))
			.or_else(|| caps.get(3))
			.map_or("", |m| m.as_str());
		let href = decode_entities(href.trim());
		let inner = strip_tags(caps.get(4).map_or("", |m| m.as_str()));
		push(href, Some(inner).filter(|t| !t.is_empty()), &mut links);
	}
	for source in [html, text] {
		for m in BARE_URL_RE.find_iter(source) {
			let url = decode_entities(m.as_str());
			push(url, None, &mut links);
		}
	}
	links
}

// ─── Credential forms ─────────────────────────────────────────────────────

/// A `<form>` asking for secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialForm {
	/// `password`, `card`, `seed_phrase`, `ssn`, in first-seen order.
	pub kinds: Vec<&'static str>,
}

/// What [`scan_forms`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormScan {
	/// A form asking for secrets.
	pub credential: Option<CredentialForm>,
	/// A form posts to a site other than the sender's.
	pub external: bool,
	/// The http(s) `action` URLs of every form.
	pub actions: Vec<String>,
}

static FORM_RE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"(?is)<form\b([^>]*)>(.*?)(?:</form\s*>|\z)").expect("valid form regex")
});
/// `<input>` and `<textarea>`: a `<select>` can't take a typed secret.
static FIELD_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?is)<(input|textarea)\b([^>]*)>").expect("valid field regex"));
static ATTR_RE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r#"(?is)\b(type|name|id|placeholder|autocomplete|aria-label|action)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#,
	)
	.expect("valid attr regex")
});
/// Spelled-out password fields (`pass` alone is a ticket pass or a pass
/// type; it counts only with `type=password`, read first).
static PASSWORD_FIELD: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"(?i)(password|passwd|passcode|(?-u:\b)pwd(?-u:\b))").expect("valid regex")
});
/// Card number and CVV fields. "Security code" alone is not one: it is
/// usually a verification code, and next to a card number the form is a
/// card form already.
static CARD_FIELD: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"(?i)(card[\s_.-]?(number|num|no)|credit[\s_.-]?card|(?-u:\b)cc[\s_.-]?(num|number)|(?-u:\b)ccn(?-u:\b)|(?-u:\b)cvv2?(?-u:\b)|(?-u:\b)cvc(?-u:\b)|(?-u:\b)csc(?-u:\b))",
	)
	.expect("valid regex")
});
static GIFT_CARD: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)gift[\s_.-]?card").expect("valid regex"));
static SEED_FIELD: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"(?i)(seed[\s_.-]?phrase|recovery[\s_.-]?phrase|secret[\s_.-]?phrase|wallet[\s_.-]?phrase|mnemonic|private[\s_.-]?key)",
	)
	.expect("valid regex")
});
/// "12 words" asks for a seed phrase only with wallet words around it.
static WORD_COUNT: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)(12|24)[\s_.-]?words?").expect("valid regex"));
static SEED_CONTEXT: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"(?i)(seed|recovery|mnemonic|phrase|wallet|secret)").expect("valid regex")
});
/// One input per seed word (`word1` ... `word12`).
static SEED_WORD_INPUT: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"(?i)^(word|seed|mnemonic|phrase)[\s_.-]?[0-9]{1,2}$").expect("valid regex")
});
static SSN_FIELD: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"(?i)((?-u:\b)ssn(?-u:\b)|social[\s_.-]?security)").expect("valid regex")
});

/// Inputs named like seed words that make a seed-phrase form.
const SEED_WORD_INPUTS: usize = 12;

fn attrs(tag: &str) -> Vec<(String, String)> {
	ATTR_RE
		.captures_iter(tag)
		.map(|c| {
			let value = c
				.get(2)
				.or_else(|| c.get(3))
				.or_else(|| c.get(4))
				.map_or("", |m| m.as_str());
			(c[1].to_ascii_lowercase(), decode_entities(value))
		})
		.collect()
}

fn attr_value(attributes: &[(String, String)], key: &str) -> Option<String> {
	attributes
		.iter()
		.find(|(k, _)| k == key)
		.map(|(_, v)| v.to_ascii_lowercase())
}

/// What one form field asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldKind {
	Secret(&'static str),
	/// One seed word input (`word3`).
	SeedWord,
}

/// What a form field asks for, if it is a secret.
fn field_kind(attributes: &[(String, String)]) -> Option<FieldKind> {
	let value = |key: &str| attr_value(attributes, key);
	if value("type").as_deref() == Some("password") {
		return Some(FieldKind::Secret("password"));
	}
	match value("autocomplete").as_deref() {
		Some("current-password" | "new-password") => return Some(FieldKind::Secret("password")),
		Some("cc-number" | "cc-csc") => return Some(FieldKind::Secret("card")),
		_ => {}
	}
	if ["name", "id"]
		.iter()
		.filter_map(|k| value(k))
		.any(|v| SEED_WORD_INPUT.is_match(&v))
	{
		return Some(FieldKind::SeedWord);
	}
	let described: String = ["name", "id", "placeholder", "aria-label"]
		.iter()
		.filter_map(|k| value(k))
		.collect::<Vec<_>>()
		.join(" ");
	let gift = GIFT_CARD.is_match(&described);
	if SEED_FIELD.is_match(&described)
		|| (WORD_COUNT.is_match(&described) && SEED_CONTEXT.is_match(&described))
	{
		Some(FieldKind::Secret("seed_phrase"))
	} else if !gift && CARD_FIELD.is_match(&described) {
		Some(FieldKind::Secret("card"))
	} else if PASSWORD_FIELD.is_match(&described) {
		Some(FieldKind::Secret("password"))
	} else if SSN_FIELD.is_match(&described) {
		Some(FieldKind::Secret("ssn"))
	} else {
		None
	}
}

/// The secrets one form's fields ask for, in first-seen order.
fn form_kinds(fields: &str) -> Vec<&'static str> {
	let mut kinds: Vec<&'static str> = Vec::new();
	let mut seed_words = 0;
	for field in FIELD_RE.captures_iter(fields) {
		match field_kind(&attrs(&field[2])) {
			Some(FieldKind::Secret(kind)) if !kinds.contains(&kind) => kinds.push(kind),
			Some(FieldKind::SeedWord) => seed_words += 1,
			_ => {}
		}
	}
	if seed_words >= SEED_WORD_INPUTS && !kinds.contains(&"seed_phrase") {
		kinds.push("seed_phrase");
	}
	kinds
}

/// The forms in `html`: a credential form (if any asks for secrets),
/// whether any form posts to a site other than `sender_site`, and the
/// forms' action URLs.
pub fn scan_forms(html: &str, sender_site: Option<&str>) -> FormScan {
	let html = clip(html, MAX_SCAN_BYTES);
	let mut kinds: Vec<&'static str> = Vec::new();
	let mut scan = FormScan::default();
	for form in FORM_RE.captures_iter(html) {
		let form_attrs = attrs(form.get(1).map_or("", |m| m.as_str()));
		if let Some((_, action)) = form_attrs.iter().find(|(k, _)| k == "action")
			&& let Some(host) = url_host(action)
		{
			if Some(site_of(&host).as_str()) != sender_site {
				scan.external = true;
			}
			if scan.actions.len() < MAX_LINKS {
				scan.actions
					.push(action.trim().chars().take(MAX_URL_CHARS).collect());
			}
		}
		for kind in form_kinds(form.get(2).map_or("", |m| m.as_str())) {
			if !kinds.contains(&kind) {
				kinds.push(kind);
			}
		}
	}
	scan.credential = (!kinds.is_empty()).then_some(CredentialForm { kinds });
	scan
}

// ─── Sites and link text ──────────────────────────────────────────────────

/// The site a host belongs to: its registrable domain with private PSL
/// suffixes kept apart (`a.github.io` and `b.github.io` differ), or the
/// host itself (IPs, single labels).
pub fn site_of(host: &str) -> String {
	let host = host.trim_end_matches('.').to_lowercase();
	psl::registrable_domain_with(&host, true).unwrap_or(host)
}

/// Click-tracking and link-protection redirectors: a link through them
/// does not go "somewhere else" than its text says.
const REDIRECTOR_SITES: &[&str] = &[
	"sendgrid.net",
	"list-manage.com",
	"mailchimp.com",
	"mailgun.org",
	"sparkpostmail.com",
	"mandrillapp.com",
	"hubspotlinks.com",
	"hubspotemail.net",
	"hs-sites.com",
	"createsend.com",
	"createsend1.com",
	"exacttarget.com",
	"rs6.net",
	"klaviyo.com",
	"klclick.com",
	"klclick1.com",
	"klclick2.com",
	"klclick3.com",
	"customeriomail.com",
	"mjt.lu",
	"sendibt2.com",
	"sendibt3.com",
	"sp1-brevo.net",
	"awstrack.me",
	"pstmrk.it",
	"convertkit-mail.com",
	"convertkit-mail2.com",
	"convertkit-mail3.com",
	"ck.page",
	"mlsend.com",
	"mailerlite.com",
	"acemlna.com",
	"acemlnb.com",
	"acemlnc.com",
	"acemlnd.com",
	"intercom-clicks.com",
	"substack.com",
	"beehiiv.com",
	"mail.beehiiv.com",
	"iterable.com",
	"braze.com",
	"braze.eu",
	"sailthru.com",
	"omnisend.com",
	"omnisrv.com",
	"getdrip.com",
	"dripemail2.com",
	"maillist-manage.com",
	"zohocampaigns.com",
	"loops.so",
	"ghost.io",
	"mailpoet.com",
	"emltrk.com",
	"ct.sendgrid.net",
	"postmarkapp.com",
	"urldefense.com",
	"proofpoint.com",
	"mimecastprotect.com",
	"safelinks.protection.outlook.com",
];

/// Campaign Monitor's numbered click domains (`cmail1.com` to
/// `cmail30.com`).
fn is_cmail_site(site: &str) -> bool {
	site.strip_prefix("cmail")
		.and_then(|rest| rest.strip_suffix(".com"))
		.and_then(|n| n.parse::<u8>().ok())
		.is_some_and(|n| (1..=30).contains(&n))
}

fn is_redirector(host: &str, site: &str) -> bool {
	REDIRECTOR_SITES.contains(&site)
		|| is_cmail_site(site)
		|| REDIRECTOR_SITES
			.iter()
			.any(|r| host == *r || host.ends_with(&format!(".{r}")))
}

/// Query parameters that carry a redirect target (`google.com/url?q=`,
/// `l.facebook.com/l.php?u=`, ESP trackers).
const REDIRECT_PARAMS: &[&str] = &[
	"url",
	"q",
	"u",
	"redirect",
	"redirect_url",
	"redirect_uri",
	"redirecturl",
	"target",
	"dest",
	"destination",
	"link",
	"to",
	"goto",
	"out",
	"r",
	"continue",
	"next",
];

/// Whether `href` is a redirect whose target (a query parameter above) is
/// on `shown_site`.
fn redirects_to(href: &str, shown_site: &str) -> bool {
	let Ok(parsed) = reqwest::Url::parse(href.trim()) else {
		return false;
	};
	parsed.query_pairs().any(|(key, value)| {
		REDIRECT_PARAMS.contains(&key.to_ascii_lowercase().as_str())
			&& url_host(&value)
				.or_else(|| text_host(&value).map(|t| t.host))
				.is_some_and(|host| site_of(&host) == shown_site)
	})
}

/// Short-link and alternate domains a brand owns, keyed by the owner a
/// link counts as (the brand's label, or a site for non-protected ones).
const SITE_ALIASES: &[(&str, &[&str])] = &[
	(
		"amazon",
		&["amzn.to", "a.co", "amzn.com", "amzn.eu", "amzn.in"],
	),
	("linkedin", &["lnkd.in"]),
	(
		"microsoft",
		&["aka.ms", "msft.it", "microsoft365.com", "office.com"],
	),
	("paypal", &["paypal.me"]),
	("whatsapp", &["wa.me"]),
	("facebook", &["fb.me", "fb.com", "m.me", "fb.watch"]),
	("instagram", &["instagr.am"]),
	(
		"google",
		&[
			"youtu.be",
			"youtube.com",
			"forms.gle",
			"goo.gle",
			"g.co",
			"g.page",
		],
	),
	("twitter", &["x.com", "twitter.com"]),
	("dropbox", &["db.tt"]),
	("apple", &["apple.co"]),
	("netflix", &["netflix.net"]),
];

/// Public suffixes a brand runs country or generic sites on
/// (`amazon.co.uk` is Amazon; `paypal.top` is not).
const BRAND_SUFFIXES: &[&str] = &[
	"com", "net", "org", "co", "us", "ca", "uk", "co.uk", "ie", "de", "at", "ch", "fr", "be", "nl",
	"lu", "it", "es", "pt", "se", "no", "dk", "fi", "pl", "cz", "gr", "tr", "com.tr", "ru", "in",
	"co.in", "jp", "co.jp", "cn", "com.cn", "hk", "com.hk", "tw", "com.tw", "kr", "co.kr", "sg",
	"com.sg", "my", "com.my", "ph", "com.ph", "id", "co.id", "th", "co.th", "vn", "com.vn", "au",
	"com.au", "nz", "co.nz", "za", "co.za", "br", "com.br", "mx", "com.mx", "ar", "com.ar", "cl",
	"com.co", "pe", "com.pe", "ae", "sa", "com.sa", "eg", "com.eg", "il", "co.il",
];

/// Who a site belongs to for link-text comparison: the brand for a
/// protected brand's site on a usual suffix or one of its aliases, else
/// the site itself.
fn site_owner(site: &str) -> String {
	if let Some((owner, _)) = SITE_ALIASES.iter().find(|(_, sites)| sites.contains(&site)) {
		return (*owner).to_string();
	}
	let (registrable, label) = registrable_and_label(site, true);
	let suffix = registrable
		.strip_prefix(&label)
		.and_then(|s| s.strip_prefix('.'))
		.unwrap_or_default();
	if (PROTECTED_BRANDS.contains(&label.as_str()) || label == "twitter")
		&& BRAND_SUFFIXES.contains(&suffix)
	{
		return label;
	}
	site.to_string()
}

/// The protected brand a site belongs to (`paypal.com`, `amzn.to`).
fn brand_site(site: &str) -> bool {
	PROTECTED_BRANDS.contains(&site_owner(site).as_str())
}

/// Sites whose links are ordinary footers (social profiles, app stores):
/// a lure phrase next to only these is not sent off-site.
const BENIGN_SITES: &[&str] = &[
	"twitter.com",
	"x.com",
	"linkedin.com",
	"facebook.com",
	"instagram.com",
	"youtube.com",
	"github.com",
	"tiktok.com",
	"pinterest.com",
	"threads.net",
	"mastodon.social",
	"bsky.app",
];
const BENIGN_HOSTS: &[&str] = &["apps.apple.com", "play.google.com", "itunes.apple.com"];

/// A social or app-store link that is not a redirect (`l.facebook.com`,
/// `?url=`).
fn is_benign_link(link: &Link, site: &str) -> bool {
	let host_ok = BENIGN_HOSTS.contains(&link.host.as_str())
		|| (BENIGN_SITES.contains(&site)
			&& !link.host.starts_with("l.")
			&& !link.host.starts_with("lm."));
	if !host_ok {
		return false;
	}
	let lower = link.url.to_ascii_lowercase();
	let query = lower.split_once('?').map_or("", |(_, q)| q);
	!(query.contains("http") || query.contains("%3a%2f%2f") || query.contains("www."))
}

static URLISH_TEXT: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"(?i)^(https?://)?([a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)+)\.?(?::[0-9]{1,5})?([/?#]\S*)?$")
		.expect("valid url-ish regex")
});

/// TLDs that are also common file extensions: link text such as
/// "report.zip" is a file name unless it has a scheme or `www.`.
const FILE_LIKE_TLDS: &[&str] = &["zip", "mov", "pdf", "doc", "app", "sh", "py", "rs", "md"];

/// The host a link's visible text names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextHost {
	pub host: String,
	/// The text reads as a URL or host, not a capitalised `Word.Tld` that
	/// may be a product name (`ASP.NET`, `Socket.IO`). A scheme, `www.` or
	/// a path always reads as a URL.
	pub explicit: bool,
}

/// The host named by a link's visible text, when the text is itself a URL
/// or domain (`https://paypal.com/x`, `www.chase.com`, `paypal.com`).
pub fn text_host(text: &str) -> Option<TextHost> {
	let text = text.trim().trim_end_matches(['.', ',', ';', ':', ')']);
	let caps = URLISH_TEXT.captures(text)?;
	let host = caps.get(2)?.as_str().to_lowercase();
	let raw_host = caps.get(2)?.as_str();
	// `ASP.NET`, `Socket.IO`, `Node.js`: two labels written with capitals.
	let product_name =
		raw_host.chars().any(|c| c.is_ascii_uppercase()) && raw_host.matches('.').count() == 1;
	let url_like = caps.get(1).is_some()
		|| host.starts_with("www.")
		|| caps.get(3).is_some_and(|p| p.as_str().len() > 1);
	let explicit = url_like || !product_name;
	let tld = host.rsplit('.').next().unwrap_or_default();
	if !psl::has_known_tld(&host) || (!url_like && FILE_LIKE_TLDS.contains(&tld)) {
		return None;
	}
	Some(TextHost { host, explicit })
}

// ─── Phrases ──────────────────────────────────────────────────────────────

/// Account-takeover / payment lures. Only counted with an off-site link.
static PHRASES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
	[
		(
			r"verify\s+(your|the)\s+(account|identity|information|details|wallet|billing)",
			"verify_account",
		),
		(
			r"(account|mailbox|access|wallet|card)\s+(has\s+been|have\s+been|will\s+be|is|was)\s+(temporarily\s+)?(suspended|locked|disabled|limited|restricted|deactivated|frozen|terminated|on\s+hold)",
			"account_suspended",
		),
		(
			r"(unusual|suspicious|unauthori[sz]ed|unrecogni[sz]ed)\s+(sign[\s-]?in|log[\s-]?in|activity|access|transaction|payment|attempt)",
			"unusual_activity",
		),
		(
			r"confirm\s+(your\s+)?(password|credentials|identity|payment\s+details|billing\s+details|card\s+details|banking\s+details|seed\s+phrase)",
			"confirm_credentials",
		),
		(
			r"update\s+(your\s+)?(payment|billing|card|bank|banking)\s+(details|information|info|method)",
			"update_payment",
		),
		(
			r"password\s+(expires|will\s+expire|has\s+expired|is\s+expiring)",
			"password_expiry",
		),
		(
			r"(mailbox|storage)\s+(is\s+)?(full|almost\s+full|quota\s+exceeded)",
			"mailbox_quota",
		),
		(
			r"(within|in\s+the\s+next)\s+(12|24|48|72)\s+hours?\s+(or|to\s+avoid)",
			"urgent_deadline",
		),
		(
			r"(failure|fail)\s+to\s+(verify|confirm|update|comply|respond)",
			"failure_to_act",
		),
		(
			r"(re-?activate|restore|unlock|reinstate|unfreeze)\s+(your\s+)?(account|access|wallet)",
			"reactivate_account",
		),
		(
			r"(claim\s+your\s+(refund|reward|prize|airdrop|tokens)|you\s+have\s+(won|been\s+selected))",
			"prize_lure",
		),
		(
			r"(validate|sync|rectify)\s+(your\s+)?wallet",
			"wallet_validate",
		),
	]
	.into_iter()
	.map(|(re, id)| {
		(
			Regex::new(&format!("(?i){re}")).expect("valid phrase regex"),
			id,
		)
	})
	.collect()
});

/// The lure phrases in `text`, in list order.
pub fn find_phrases(text: &str) -> Vec<&'static str> {
	let text = clip(text, MAX_SCAN_BYTES);
	PHRASES
		.iter()
		.filter(|(re, _)| re.is_match(text))
		.map(|(_, id)| *id)
		.collect()
}

// ─── Brand display names ──────────────────────────────────────────────────

/// Brands that are also everyday words or first names ("Chase Miller",
/// "Apple Valley Dental", "Outlook Weekly", "Stripes Bakery"): a display
/// name claims them only with a qualifier ([`BRAND_QUALIFIERS`]).
const AMBIGUOUS_BRANDS: &[&str] = &["chase", "apple", "outlook", "stripe"];

/// Words that make an ambiguous brand in a display name the company
/// ("Chase Bank", "Apple Support", "Stripe Billing").
const BRAND_QUALIFIERS: &[&str] = &[
	"bank",
	"banking",
	"id",
	"support",
	"pay",
	"payments",
	"store",
	"account",
	"accounts",
	"security",
	"team",
	"billing",
	"service",
	"services",
	"customer",
	"care",
	"help",
	"alert",
	"alerts",
	"online",
	"notification",
	"notifications",
	"verification",
	"card",
	"icloud",
	"prime",
	"web",
	"mail",
	"inc",
	"official",
	"no-reply",
	"noreply",
];

/// The protected brand a From display name claims when the sender's domain
/// is not that brand's. Whole words only (one word, or two or three
/// adjacent words spelling the brand: "Wells Fargo", "Pay Pal"), never a
/// word that merely contains a brand ("Pinstripe"). A brand word equal to
/// the sender's local part is a person's name (`Chase <chase@...>`).
pub fn spoofed_brand(display_name: &str, sender_address: &str) -> Option<&'static str> {
	if display_name.is_empty() {
		return None;
	}
	let sender_domain = crate::content_guard::extract_domain(sender_address);
	let bare = sender_address
		.rsplit_once('<')
		.map_or(sender_address, |(_, rest)| rest.trim_end_matches('>'));
	let local_part = bare
		.rsplit_once('@')
		.map_or("", |(local, _)| local)
		.trim()
		.to_lowercase();
	let mapped: String = display_name
		.to_lowercase()
		.chars()
		.map(lookalike_char)
		.collect();
	let words: Vec<&str> = mapped
		.split(|c: char| !c.is_ascii_alphanumeric())
		.filter(|w| !w.is_empty())
		.collect();
	let sender_labels: HashSet<&str> = sender_domain
		.split(['.', '-'])
		.filter(|l| !l.is_empty())
		.collect();
	let qualified = words.iter().any(|w| BRAND_QUALIFIERS.contains(w));
	PROTECTED_BRANDS.iter().copied().find(|brand| {
		if sender_labels.contains(brand) || local_part == *brand {
			return false;
		}
		let named = (0..words.len()).any(|i| {
			(1..=3)
				.filter(|n| i + n <= words.len())
				.any(|n| words[i..i + n].concat() == *brand)
		});
		named && (!AMBIGUOUS_BRANDS.contains(brand) || qualified)
	})
}

// ─── Analysis ─────────────────────────────────────────────────────────────

/// What [`analyze`] reads.
#[derive(Debug, Clone, Default)]
pub struct PhishingInput<'a> {
	/// The From header (`"Name <a@b.com>"` or bare).
	pub from: Option<&'a str>,
	pub subject: Option<&'a str>,
	pub text: Option<&'a str>,
	pub html: Option<&'a str>,
}

/// Every phishing signal found in one message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhishingAnalysis {
	/// Unique http(s) URLs, at most [`MAX_LINKS`], off-site ones first,
	/// redacted ([`redact_url`]: no query or fragment).
	pub urls: Vec<String>,
	/// The sender's site ([`site_of`] the From domain).
	pub sender_site: Option<String>,
	/// Unique sites linked to other than the sender's, at most
	/// [`MAX_LINKS`], suspicious ones (look-alikes, link text mismatches,
	/// form actions) first: what link reputation checks.
	pub offsite_sites: Vec<String>,
	/// One redacted URL per site in [`Self::offsite_sites`] (Safe Browsing).
	pub offsite_urls: Vec<String>,
	/// More off-site sites than [`MAX_LINKS`]: some were not checked.
	pub many_sites: bool,
	/// The body is larger than [`MAX_SCAN_BYTES`]: the rest was not read.
	pub scan_truncated: bool,
	/// An off-site link other than social / app-store footers.
	pub offsite_cta: bool,
	pub credential_form: Option<CredentialForm>,
	pub external_form: bool,
	/// `(text host, href host)` per mismatching link.
	pub link_text_mismatches: Vec<(String, String)>,
	/// A mismatch whose text names a protected brand's domain.
	pub brand_text_mismatch: bool,
	pub lookalike_links: Vec<String>,
	pub lookalike_from: bool,
	pub brand_spoof: Option<&'static str>,
	/// Lure phrases (only when [`Self::offsite_cta`]).
	pub phrases: Vec<&'static str>,
}

impl PhishingAnalysis {
	pub fn offsite_link(&self) -> bool {
		!self.offsite_sites.is_empty()
	}

	/// A credential form dressed up as someone else: with a look-alike
	/// link; with a look-alike From domain that also claims the brand by
	/// name or sends the victim off-site; or with a brand-spoofing display
	/// name and a form posting to another site. A look-alike From whose
	/// form and links all stay on its own site, or a display name alone, is
	/// not enough.
	pub fn strong_evidence(&self) -> bool {
		if self.credential_form.is_none() {
			return false;
		}
		let leaves_site = self.external_form || self.offsite_cta;
		!self.lookalike_links.is_empty()
			|| (self.lookalike_from && (self.brand_spoof.is_some() || leaves_site))
			|| (self.brand_spoof.is_some() && self.external_form)
	}

	/// Machine codes (`credential_form`, `lookalike_link:<host>`, ...).
	pub fn evidence(&self) -> Vec<String> {
		let mut evidence = Vec::new();
		if self.credential_form.is_some() {
			evidence.push("credential_form".to_string());
		}
		if self.external_form {
			evidence.push("external_form".to_string());
		}
		if !self.link_text_mismatches.is_empty() {
			evidence.push("link_text_mismatch".to_string());
		}
		evidence.extend(
			self.lookalike_links
				.iter()
				.map(|host| format!("lookalike_link:{host}")),
		);
		if self.lookalike_from {
			evidence.push("lookalike_from".to_string());
		}
		if self.brand_spoof.is_some() {
			evidence.push("brand_spoof".to_string());
		}
		evidence.extend(self.phrases.iter().map(|p| format!("phrase:{p}")));
		if self.many_sites {
			evidence.push("many_sites".to_string());
		}
		if self.scan_truncated {
			evidence.push("scan_truncated".to_string());
		}
		evidence
	}

	/// Severity and `phish:*` reasons from these signals alone.
	pub fn verdict(&self) -> (OutboundAbuseSeverity, Vec<String>) {
		let cred = self.credential_form.is_some();
		let mismatch = !self.link_text_mismatches.is_empty();
		let lookalike_link = !self.lookalike_links.is_empty();
		let phrase = !self.phrases.is_empty();
		let spoof = self.brand_spoof.is_some();
		let kinds = [
			cred,
			mismatch,
			lookalike_link,
			self.lookalike_from,
			spoof,
			phrase,
			self.external_form,
		]
		.iter()
		.filter(|s| **s)
		.count();

		// A link showing a brand's site that goes elsewhere blocks only
		// with something else pointing at phishing; alone it is often an
		// affiliate, regional or tracked link.
		let brand_mismatch_high = self.brand_text_mismatch
			&& (cred || lookalike_link || self.lookalike_from || spoof || self.phrases.len() >= 2);
		let high = self.strong_evidence()
			|| brand_mismatch_high
			|| (cred && (phrase || mismatch))
			|| (lookalike_link && (phrase || mismatch))
			|| kinds >= 3;
		let medium = cred
			|| mismatch
			|| self.phrases.len() >= 2
			|| kinds >= 2
			|| (self.scan_truncated && self.offsite_link());
		let severity = if high {
			OutboundAbuseSeverity::High
		} else if medium {
			OutboundAbuseSeverity::Medium
		} else {
			OutboundAbuseSeverity::None
		};
		if severity == OutboundAbuseSeverity::None {
			return (severity, Vec::new());
		}

		let mut reasons = Vec::new();
		if cred {
			reasons.push("phish:credential_form".to_string());
		}
		if self.external_form {
			reasons.push("phish:external_form".to_string());
		}
		if self.brand_text_mismatch {
			reasons.push("phish:brand_link_text_mismatch".to_string());
		} else if mismatch {
			reasons.push("phish:link_text_mismatch".to_string());
		}
		if lookalike_link {
			reasons.push("phish:lookalike_link".to_string());
		}
		if self.lookalike_from {
			reasons.push("phish:lookalike_from".to_string());
		}
		if let Some(brand) = self.brand_spoof {
			reasons.push(format!("phish:brand_spoof:{brand}"));
		}
		reasons.extend(self.phrases.iter().map(|p| format!("phish:phrase:{p}")));
		if self.scan_truncated && self.offsite_link() {
			reasons.push("phish:scan_truncated".to_string());
		}
		(severity, reasons)
	}
}

/// How much an off-site site matters for reputation checks (lower first).
fn site_priority(lookalike: bool, mismatch: bool, anchored: bool) -> u8 {
	match (lookalike || mismatch, anchored) {
		(true, _) => 0,
		(false, true) => 1,
		(false, false) => 2,
	}
}

/// Every phishing signal in a message.
pub fn analyze(input: &PhishingInput<'_>) -> PhishingAnalysis {
	let from = input.from.unwrap_or("");
	let sender_domain = crate::content_guard::extract_domain(from);
	let sender_site = (!sender_domain.is_empty()).then(|| site_of(&sender_domain));
	let html = input.html.unwrap_or("");
	let text = input.text.unwrap_or("");
	let links = extract_links(input.html, input.text);
	let forms = scan_forms(html, sender_site.as_deref());

	let is_own = |site: &str| sender_site.as_deref() == Some(site);

	let mut analysis = PhishingAnalysis {
		sender_site: sender_site.clone(),
		scan_truncated: (html.len() > MAX_SCAN_BYTES || text.len() > MAX_SCAN_BYTES)
			&& !links.is_empty(),
		..PhishingAnalysis::default()
	};

	// Off-site sites in first-seen order: (site, first URL, priority).
	let mut sites: Vec<(String, String, u8)> = Vec::new();
	let mut note_site =
		|site: &str, url: &str, priority: u8| match sites.iter_mut().find(|(s, _, _)| s == site) {
			Some(entry) => entry.2 = entry.2.min(priority),
			None => sites.push((site.to_string(), url.to_string(), priority)),
		};

	let mut lookalike_seen = HashSet::new();
	for link in &links {
		let site = site_of(&link.host);
		if is_own(&site) {
			continue;
		}
		if !is_benign_link(link, &site) {
			analysis.offsite_cta = true;
		}

		let lookalike = lookalike_host(&link.host);
		if lookalike
			&& analysis.lookalike_links.len() < MAX_LOOKALIKE_HOSTS
			&& lookalike_seen.insert(link.host.clone())
		{
			analysis.lookalike_links.push(link.host.clone());
		}

		// The visible text names one site, the link goes to a site with
		// another owner. Click trackers, redirects to the shown site, text
		// naming the sender's own site (its ESP's tracking) and bare
		// product names (`ASP.NET`) are not mismatches.
		let mut mismatch = false;
		if let Some(shown) = link.text.as_deref().and_then(text_host) {
			let shown_site = site_of(&shown.host);
			let shown_brand = brand_site(&shown_site);
			if site_owner(&shown_site) != site_owner(&site)
				&& !is_own(&shown_site)
				&& (shown.explicit || shown_brand || lookalike_host(&shown.host))
				&& !is_redirector(&link.host, &site)
				&& !redirects_to(&link.url, &shown_site)
			{
				mismatch = true;
				if shown_brand {
					analysis.brand_text_mismatch = true;
				}
				analysis
					.link_text_mismatches
					.push((shown.host, link.host.clone()));
			}
		}
		note_site(
			&site,
			&link.url,
			site_priority(lookalike, mismatch, link.text.is_some()),
		);
	}
	for action in &forms.actions {
		if let Some(host) = url_host(action) {
			let site = site_of(&host);
			if !is_own(&site) {
				note_site(&site, action, 0);
			}
		}
	}

	// Reputation: suspicious sites first, then anchors, then bare URLs.
	sites.sort_by_key(|(_, _, priority)| *priority);
	analysis.many_sites = sites.len() > MAX_LINKS;
	sites.truncate(MAX_LINKS);
	for (site, url, _) in &sites {
		analysis.offsite_sites.push(site.clone());
		if let Some(url) = redact_url(url)
			&& !analysis.offsite_urls.contains(&url)
		{
			analysis.offsite_urls.push(url);
		}
	}
	// Reported URLs: the checked sites' first URLs, then the rest in order.
	let mut urls: Vec<String> = analysis.offsite_urls.clone();
	for link in &links {
		if urls.len() >= MAX_LINKS {
			break;
		}
		if let Some(url) = redact_url(&link.url)
			&& !urls.contains(&url)
		{
			urls.push(url);
		}
	}
	analysis.urls = urls;

	analysis.credential_form = forms.credential;
	analysis.external_form = forms.external;

	if !sender_domain.is_empty() {
		analysis.lookalike_from = lookalike_host(&sender_domain);
		analysis.brand_spoof =
			spoofed_brand(&crate::content_guard::extract_display_name(from), from);
	}

	if analysis.offsite_cta || forms.external {
		let body = format!(
			"{} {} {}",
			input.subject.unwrap_or(""),
			clip(text, MAX_SCAN_BYTES),
			strip_tags(clip(html, MAX_SCAN_BYTES))
		);
		analysis.phrases = find_phrases(&body);
	}
	analysis
}

#[cfg(test)]
mod tests {
	use super::*;

	fn run(from: &str, subject: &str, text: Option<&str>, html: Option<&str>) -> PhishingAnalysis {
		analyze(&PhishingInput {
			from: Some(from),
			subject: Some(subject),
			text,
			html,
		})
	}

	// ── copied from admin domain_risk.rs ──

	#[test]
	fn normalises_lookalike_labels() {
		assert_eq!(normalise_label("paypa1-secure-login"), "paypal");
		assert_eq!(normalise_label("rnicrosoft"), "microsoft");
		assert_eq!(normalise_label("\u{0430}pple"), "apple");
	}

	#[test]
	fn levenshtein_distances() {
		assert_eq!(levenshtein("paypal", "paypal"), 0);
		assert_eq!(levenshtein("paypa", "paypal"), 1);
		assert_eq!(levenshtein("kitten", "sitting"), 3);
		assert_eq!(levenshtein("", "abc"), 3);
	}

	#[test]
	fn finds_brand_lookalikes() {
		assert_eq!(find_lookalike_brand("paypa1-login.xyz"), Some("paypal"));
		assert_eq!(find_lookalike_brand("paypal-invoices.com"), Some("paypal"));
		assert_eq!(find_lookalike_brand("mail.paypal.com"), None);
		assert_eq!(find_lookalike_brand("appletreebakery.com"), None);
		assert_eq!(find_lookalike_brand("dhl.co.uk"), None);
		assert_eq!(find_lookalike_brand("dh1.com"), Some("dhl"));
		assert_eq!(find_lookalike_brand("acmecorp.com"), None);
		assert_eq!(find_lookalike_brand("micros0ft.co.uk"), Some("microsoft"));
	}

	// ── look-alike hosts ──

	#[test]
	fn punycode_homoglyphs_are_lookalikes() {
		// "pаypal.com" with a Cyrillic а.
		let host = idna::domain_to_ascii("p\u{0430}ypal.com").unwrap();
		assert!(host.starts_with("xn--"));
		assert!(has_mixed_script_label(&host));
		assert!(lookalike_host(&host));
		assert_eq!(find_lookalike_brand(&host), Some("paypal"));
		// A whole-Cyrillic domain is not a homograph.
		let russian = idna::domain_to_ascii("пример.рф").unwrap();
		assert!(!has_mixed_script_label(&russian));
		assert!(!lookalike_host(&russian));
	}

	#[test]
	fn brand_domains_in_subdomains_and_private_suffixes() {
		assert!(lookalike_host("paypal.com.secure-login.xyz"));
		assert!(lookalike_host("paypal-login.github.io"));
		assert!(!lookalike_host("www.paypal.com"));
		assert!(!lookalike_host("docs.github.com"));
		assert!(!lookalike_host("login.acme.com"));
		assert!(!lookalike_host("app.acme-corp.io"));
	}

	#[test]
	fn common_and_brand_owned_sites_are_not_lookalikes() {
		for site in [
			"apply.workable.com",
			"apply.com",
			"ample.com",
			"phase.com",
			"chose.com",
			"email.com",
			"stride.com",
			"amazonaws.com",
			"s3.amazonaws.com",
			"googleusercontent.com",
			"microsoftonline.com",
			"paypalobjects.com",
			"dropboxusercontent.com",
			"outlookindia.com",
			"netflixtechblog.com",
			"github.com",
			"youtube.com",
			"twitter.com",
			"zoom.us",
			"appleinsider.com",
			"googlemail.com",
			"chasecenter.com",
		] {
			assert!(!lookalike_host(site), "{site}");
		}
	}

	#[test]
	fn typical_phishing_hosts_are_lookalikes() {
		for site in [
			"paypal-resolution-center.com",
			"secure-paypa1-verify.net",
			"amazon-prime-renewal.com",
			"apple-id-support.co",
			"rnicrosoft.com",
			"faceb00k.com",
			"linkedln.com",
			"gooogle.com",
			"office365-login.online",
			"metamask-wallet.app",
			"dhl-delivery.top",
			"netflix-billing.com",
			"applesupport.com",
		] {
			assert!(lookalike_host(site), "{site}");
		}
	}

	// ── links ──

	#[test]
	fn extracts_anchor_text_and_bare_urls_deduplicated() {
		let links = extract_links(
			Some(
				r#"<a href="https://acme.com/a?x=1&amp;y=2"><b>Open</b> it</a> https://other.io/p <a href='mailto:x@y.z'>m</a>"#,
			),
			Some("see https://other.io/p and https://third.dev"),
		);
		let urls: Vec<&str> = links.iter().map(|l| l.url.as_str()).collect();
		assert_eq!(
			urls,
			vec![
				"https://acme.com/a?x=1&y=2",
				"https://other.io/p",
				"https://third.dev"
			]
		);
		assert_eq!(links[0].text.as_deref(), Some("Open it"));
		assert_eq!(links[0].host, "acme.com");
	}

	#[test]
	fn caps_reported_urls_and_checked_sites_at_fifty() {
		let html: String = (0..80)
			.map(|i| format!("<a href=\"https://h{i}.example{i}.net/\">x</a>"))
			.collect();
		assert_eq!(extract_links(Some(&html), None).len(), 80);
		let a = run("Acme <a@acme.com>", "News", None, Some(&html));
		assert_eq!(a.urls.len(), MAX_LINKS);
		assert_eq!(a.offsite_sites.len(), MAX_LINKS);
		assert!(a.many_sites);
		assert!(a.evidence().contains(&"many_sites".to_string()));
	}

	#[test]
	fn decoy_links_do_not_hide_the_real_one() {
		// 60 own-site decoys and 60 throwaway sites, then the phishing link.
		let mut html: String = (0..60)
			.map(|i| format!("<a href=\"https://acme.com/?{i}\" style=\"display:none\">.</a>"))
			.collect();
		html.extend((0..60).map(|i| format!("https://decoy{i}.net/ ")));
		html.push_str(
			r#"<a href="https://paypa1-secure-login.com/verify">Restore your account</a>"#,
		);
		let a = run(
			"Acme <a@acme.com>",
			"Your account has been suspended",
			None,
			Some(&html),
		);
		assert_eq!(
			a.lookalike_links,
			vec!["paypa1-secure-login.com".to_string()]
		);
		assert_eq!(a.offsite_sites[0], "paypa1-secure-login.com");
		assert_eq!(a.offsite_urls[0], "https://paypa1-secure-login.com/verify");
		assert!(
			a.urls
				.contains(&"https://paypa1-secure-login.com/verify".to_string())
		);
		assert_eq!(a.verdict().0, OutboundAbuseSeverity::High);
	}

	#[test]
	fn padding_past_the_scan_limit_is_a_signal() {
		let mut html = "x".repeat(MAX_SCAN_BYTES + 10);
		html.push_str(r#"<a href="https://evil.example.xyz/">Open</a>"#);
		let a = run(
			"Acme <a@acme.com>",
			"Hi",
			Some("see https://other.example.org/"),
			Some(&html),
		);
		assert!(a.scan_truncated);
		let (severity, reasons) = a.verdict();
		assert_eq!(severity, OutboundAbuseSeverity::Medium);
		assert!(reasons.contains(&"phish:scan_truncated".to_string()));
	}

	#[test]
	fn urls_are_redacted() {
		assert_eq!(
			redact_url("https://user:pw@Acme.com/reset/x?token=abc#frag").as_deref(),
			Some("https://acme.com/reset/x")
		);
		assert_eq!(redact_url("mailto:a@b.c"), None);
		let a = run(
			"Acme <a@acme.com>",
			"x",
			Some("https://acme.com/login?magic=secret https://other.example.org/p?t=1"),
			None,
		);
		assert_eq!(
			a.urls,
			vec![
				"https://other.example.org/p".to_string(),
				"https://acme.com/login".to_string()
			]
		);
		assert_eq!(
			a.offsite_urls,
			vec!["https://other.example.org/p".to_string()]
		);
	}

	#[test]
	fn text_hosts_only_for_url_like_text() {
		let host = |t: &str| text_host(t).map(|h| (h.host, h.explicit));
		assert_eq!(
			host("https://PayPal.com/signin"),
			Some(("paypal.com".to_string(), true))
		);
		assert_eq!(
			host("www.chase.com"),
			Some(("www.chase.com".to_string(), true))
		);
		assert_eq!(host("paypal.com."), Some(("paypal.com".to_string(), true)));
		assert_eq!(host("PayPal.com"), Some(("paypal.com".to_string(), false)));
		assert_eq!(
			host("twitter.com/acme"),
			Some(("twitter.com".to_string(), true))
		);
		assert_eq!(host("ASP.NET"), Some(("asp.net".to_string(), false)));
		assert_eq!(text_host("Click here"), None);
		assert_eq!(text_host("Log in"), None);
		assert_eq!(text_host("report.pdf"), None);
		assert_eq!(text_host("notes.zip"), None);
		assert_eq!(text_host("v1.2"), None);
	}

	#[test]
	fn link_text_mismatch_is_flagged() {
		let a = run(
			"Billing <billing@acme-mailer.com>",
			"Payment issue",
			None,
			Some(r#"<a href="https://evil-host.xyz/pp">https://www.paypal.com/myaccount</a>"#),
		);
		assert_eq!(
			a.link_text_mismatches,
			vec![("www.paypal.com".to_string(), "evil-host.xyz".to_string())]
		);
		assert!(a.brand_text_mismatch);
		// Alone it is medium (affiliate and regional links do this too);
		// with a lure it blocks.
		assert_eq!(a.verdict().0, OutboundAbuseSeverity::Medium);
		let b = run(
			"Billing <billing@acme-mailer.com>",
			"Payment issue",
			Some(
				"Your account has been limited. Verify your account within 24 hours or it will be closed.",
			),
			Some(r#"<a href="https://evil-host.xyz/pp">https://www.paypal.com/myaccount</a>"#),
		);
		assert_eq!(b.verdict().0, OutboundAbuseSeverity::High);

		let plain = run(
			"News <news@acme.com>",
			"Hi",
			None,
			Some(r#"<a href="https://evil-host.xyz/">docs.somewhere.org</a>"#),
		);
		assert!(!plain.brand_text_mismatch);
		assert_eq!(plain.verdict().0, OutboundAbuseSeverity::Medium);
	}

	#[test]
	fn tracked_links_and_own_domain_text_are_not_mismatches() {
		// ESP click tracking rewrites the href; the text names the target.
		let a = run(
			"News <news@acme.com>",
			"Our update",
			None,
			Some(
				r#"<a href="https://u123.ct.sendgrid.net/ls/click?upn=abc">stripe.com/docs</a>
				<a href="https://click.example-esp.net/x">acme.com/pricing</a>
				<a href="https://acme.com/r?u=https://stripe.com">https://stripe.com</a>"#,
			),
		);
		assert!(a.link_text_mismatches.is_empty(), "{a:?}");
		assert_eq!(a.verdict().0, OutboundAbuseSeverity::None);
	}

	// ── forms ──

	#[test]
	fn credential_forms_are_detected() {
		let scan = scan_forms(
			r#"<form action="https://collect.evil.xyz/p" method=post>
				<input type="email" name="email"><input type="password" name="pw">
				<input name="card_number"><input placeholder="CVV">
			</form>"#,
			Some("acme.com"),
		);
		assert_eq!(scan.credential.unwrap().kinds, vec!["password", "card"]);
		assert!(scan.external);
		assert_eq!(scan.actions, vec!["https://collect.evil.xyz/p".to_string()]);

		let kinds = |html: &str| {
			scan_forms(html, None)
				.credential
				.map(|f| f.kinds)
				.unwrap_or_default()
		};
		assert_eq!(
			kinds(r#"<form><textarea name="recovery_phrase"></textarea></form>"#),
			vec!["seed_phrase"]
		);
		assert_eq!(
			kinds(r#"<form><input placeholder="Enter your 12 word recovery phrase"></form>"#),
			vec!["seed_phrase"]
		);
		let words: String = (1..=12)
			.map(|i| format!("<input name=\"word{i}\">"))
			.collect();
		assert_eq!(kinds(&format!("<form>{words}</form>")), vec!["seed_phrase"]);
		assert_eq!(
			kinds(r#"<form><input name="pass" type="password"></form>"#),
			vec!["password"]
		);
		assert_eq!(
			kinds(r#"<form><input name="cc-number"><input name="security_code"></form>"#),
			vec!["card"]
		);
	}

	#[test]
	fn ordinary_forms_are_not_credential_forms() {
		let scan = scan_forms(
			r#"<form action="https://acme.com/survey"><input name="rating" type="radio">
			<input name="passenger_name"><input name="shipping_address"><textarea name="comment"></textarea></form>"#,
			Some("acme.com"),
		);
		assert!(scan.credential.is_none());
		assert!(!scan.external);
		// Inputs outside a form, and the word "password" in text, are not forms.
		let scan = scan_forms(
			"<p>Reset your password</p><input type=password>",
			Some("acme.com"),
		);
		assert!(scan.credential.is_none());
		// Ticket passes, verification codes, gift cards and word-count
		// prompts are not secrets.
		for html in [
			r#"<form><select name="pass-type"><option>VIP</option></select></form>"#,
			r#"<form><select name="pass"></select></form>"#,
			r#"<form><input name="pass" placeholder="Pass holder"></form>"#,
			r#"<form><input name="security_code" placeholder="Security code"></form>"#,
			r#"<form><textarea placeholder="Describe us in 12 words"></textarea></form>"#,
			r#"<form><input name="gift_card_number" placeholder="Gift card number"></form>"#,
		] {
			assert!(scan_forms(html, None).credential.is_none(), "{html}");
		}
	}

	// ── phrases and brands ──

	#[test]
	fn phrases_need_an_offsite_link() {
		let own = run(
			"Acme <security@acme.com>",
			"Verify your account",
			Some(
				"We noticed unusual sign-in activity. Verify your account: https://acme.com/verify",
			),
			None,
		);
		assert!(own.phrases.is_empty());
		assert_eq!(own.verdict().0, OutboundAbuseSeverity::None);

		let off = run(
			"Acme <security@acme.com>",
			"Verify your account",
			Some(
				"We noticed unusual sign-in activity. Verify your account: https://acme-verify.top/v",
			),
			None,
		);
		assert_eq!(off.phrases, vec!["verify_account", "unusual_activity"]);
		assert_eq!(off.verdict().0, OutboundAbuseSeverity::Medium);
	}

	#[test]
	fn display_name_brand_spoofing() {
		assert_eq!(
			spoofed_brand("Netflix Billing", "hi@acme.com"),
			Some("netflix")
		);
		assert_eq!(spoofed_brand("N3tflix", "hi@acme.com"), Some("netflix"));
		assert_eq!(spoofed_brand("Netflix", "a@mailer.netflix.com"), None);
		assert_eq!(spoofed_brand("Acme Support", "a@acme.com"), None);
		assert_eq!(spoofed_brand("Applebee's", "a@applebees.com"), None);
		assert_eq!(spoofed_brand("", "a@acme.com"), None);
		assert_eq!(
			spoofed_brand("Wells Fargo Online", "a@x.com"),
			Some("wellsfargo")
		);
		assert_eq!(spoofed_brand("Pay Pal", "a@x.com"), Some("paypal"));
		// Ambiguous brands need a qualifier.
		assert_eq!(spoofed_brand("Chase Bank", "a@x.com"), Some("chase"));
		assert_eq!(spoofed_brand("Apple Support", "a@x.com"), Some("apple"));
		assert_eq!(
			spoofed_brand("Acme <alerts@x.com>", "Acme <alerts@x.com>"),
			None
		);
	}

	// ── verdicts ──

	#[test]
	fn credential_form_plus_lookalike_is_strong_evidence() {
		let a = run(
			"PayPal Service <service@paypa1-secure.com>",
			"Action required",
			None,
			Some(
				r#"<p>Please sign in</p><form action="https://paypa1-secure.com/s"><input type="password" name="p"></form>"#,
			),
		);
		assert!(a.lookalike_from);
		assert!(a.strong_evidence());
		let (severity, reasons) = a.verdict();
		assert_eq!(severity, OutboundAbuseSeverity::High);
		assert!(reasons.contains(&"phish:credential_form".to_string()));
		assert!(a.evidence().contains(&"credential_form".to_string()));
		assert!(a.evidence().contains(&"lookalike_from".to_string()));
	}

	#[test]
	fn credential_form_alone_is_medium_not_strong() {
		let a = run(
			"Acme <hi@acme.com>",
			"Hello",
			None,
			Some(r#"<form action="https://acme.com/login"><input type="password"></form>"#),
		);
		assert!(!a.strong_evidence());
		assert_eq!(a.verdict().0, OutboundAbuseSeverity::Medium);
	}

	#[test]
	fn lookalike_alone_is_evidence_only() {
		let a = run(
			"Acme <hi@acme.com>",
			"Hello",
			Some("Compare us with https://paypa1.com today"),
			None,
		);
		assert_eq!(a.lookalike_links, vec!["paypa1.com".to_string()]);
		assert_eq!(a.verdict().0, OutboundAbuseSeverity::None);
		// With a lure phrase it blocks.
		let b = run(
			"Acme <hi@acme.com>",
			"Account suspended",
			Some("Your account has been suspended. Restore your account at https://paypa1.com"),
			None,
		);
		assert_eq!(b.verdict().0, OutboundAbuseSeverity::High);
	}

	#[test]
	fn legitimate_transactional_mail_is_clean() {
		let cases = [
			(
				"Acme <no-reply@acme.com>",
				"Reset your password",
				r#"<p>Someone asked to reset your password.</p><a href="https://acme.com/login/reset?token=abc">Reset password</a><p>If this wasn't you, ignore this email.</p>"#,
			),
			(
				"Acme Billing <billing@mail.acme.com>",
				"Your invoice INV-0042",
				r#"<p>Thanks! Your invoice is ready.</p><a href="https://billing.acme.com/invoices/42">View invoice</a> <a href="https://acme.com/login">Log in</a><a href="https://twitter.com/acme">Twitter</a>"#,
			),
			(
				"Acme <auth@acme.com>",
				"Your login link",
				r#"<a href="https://app.acme.com/login?magic=xyz">https://app.acme.com/login?magic=xyz</a><p>This link expires in 15 minutes.</p>"#,
			),
			(
				"Acme <hello@acme.com>",
				"Welcome",
				r#"<p>Sign in with Google or pay with PayPal.</p><a href="https://www.paypal.com/">paypal.com</a><a href="https://accounts.google.com/">Google</a>"#,
			),
		];
		for (from, subject, html) in cases {
			let a = run(from, subject, None, Some(html));
			assert_eq!(
				a.verdict().0,
				OutboundAbuseSeverity::None,
				"{subject}: {a:?}"
			);
			assert!(!a.strong_evidence());
			assert!(a.lookalike_links.is_empty(), "{subject}: {a:?}");
		}
	}

	#[test]
	fn offsite_sites_skip_the_sender_and_dedupe() {
		let a = run(
			"Acme <a@send.acme.com>",
			"x",
			Some("https://acme.com/a https://www.acme.com/b https://x.io/1 https://y.x.io/2"),
			None,
		);
		assert_eq!(a.sender_site.as_deref(), Some("acme.com"));
		assert_eq!(a.offsite_sites, vec!["x.io".to_string()]);
		assert_eq!(a.urls.len(), 4);
	}

	// ── false-positive probes (review findings) ──

	fn anchor(href: &str, text: &str) -> String {
		format!(r#"<a href="{href}">{text}</a>"#)
	}

	#[test]
	fn brand_short_links_and_country_sites_are_not_mismatches() {
		for (href, text) in [
			("https://amzn.to/3xYz", "amazon.com/dp/B0C1234"),
			("https://a.co/d/abc", "https://www.amazon.com/dp/B0C1234"),
			(
				"https://www.amazon.co.uk/dp/B0C1234",
				"amazon.com/dp/B0C1234",
			),
			("https://lnkd.in/abc", "linkedin.com/in/jane"),
			("https://aka.ms/teams", "microsoft.com/teams"),
			("https://paypal.me/acme", "paypal.com/acme"),
			("https://wa.me/15551234567", "whatsapp.com"),
			("https://fb.me/acme", "facebook.com/acme"),
			("https://youtu.be/abc", "youtube.com/watch?v=abc"),
			("https://x.com/acme", "twitter.com/acme"),
			("https://dotnet.microsoft.com/apps/aspnet", "ASP.NET"),
			("https://github.com/socketio/socket.io", "Socket.IO"),
		] {
			let a = run(
				"Acme Weekly <news@acme.com>",
				"This week",
				None,
				Some(&anchor(href, text)),
			);
			assert!(a.link_text_mismatches.is_empty(), "{text} -> {href}: {a:?}");
			assert_eq!(a.verdict().0, OutboundAbuseSeverity::None, "{text}");
		}
	}

	#[test]
	fn trackers_and_redirects_to_the_shown_site_are_not_mismatches() {
		for (href, text) in [
			("https://acme.createsend1.com/t/r-l-abc", "www.google.com"),
			("https://cmail20.com/t/abc", "www.google.com"),
			("https://links.iterable.com/a/click?x=1", "stripe.com/docs"),
			(
				"https://www.google.com/url?q=https://stripe.com/docs&sa=D",
				"stripe.com",
			),
			(
				"https://l.facebook.com/l.php?u=https%3A%2F%2Fwww.paypal.com%2F",
				"paypal.com",
			),
			(
				"https://click.unlisted-esp.net/c?url=https%3A%2F%2Fbilling.stripe.com%2Fp%2Fx",
				"https://billing.stripe.com/p/x",
			),
		] {
			let a = run(
				"Acme <news@acme.com>",
				"News",
				None,
				Some(&anchor(href, text)),
			);
			assert!(a.link_text_mismatches.is_empty(), "{text} -> {href}: {a:?}");
		}
		// An unlisted tracker hiding the target with one lure phrase is
		// flagged, not blocked.
		let a = run(
			"Acme <billing@acme.com>",
			"Payment failed",
			Some("Please update your payment details."),
			Some(&anchor(
				"https://trk.unlisted-esp.net/c/abc123",
				"https://billing.stripe.com/p/session/x",
			)),
		);
		assert!(a.brand_text_mismatch);
		assert_eq!(a.verdict().0, OutboundAbuseSeverity::Medium);
	}

	#[test]
	fn dictionary_words_and_neutral_hyphenated_names_are_not_lookalikes() {
		for host in [
			"finance.com",
			"finance-alert.io",
			"finance-service.co",
			"outlooks.com",
			"chasse.fr",
			"google-partner-acme.com",
			"amazon-seller-tools.com",
			"stripe-checkout-plugin.io",
			"apple-cart.io",
			"outlook-india.com",
			"dropbox-alternatives.org",
			"dhl-tracker-app.de",
			"applecart.io",
		] {
			assert!(!lookalike_host(host), "{host}");
		}
		// Brand plus lure words still is.
		for host in [
			"paypal-secure-login.com",
			"apple-id-verify.net",
			"stripe-billing-update.io",
			"chase-online-banking.com",
			"amazon-refund-claim.com",
		] {
			assert!(lookalike_host(host), "{host}");
		}
	}

	#[test]
	fn names_and_words_are_not_brand_spoofs() {
		for name in [
			"Chase Miller",
			"Outlook Weekly",
			"Pinstripe",
			"Stripes Bakery",
			"Amazonas Tours",
			"Apple Valley Dental",
			"Dropboxes Inc",
		] {
			assert_eq!(spoofed_brand(name, "hello@smallbiz.com"), None, "{name}");
		}
		// The local part equal to the brand word is a person's name.
		assert_eq!(spoofed_brand("Chase Bank", "chase@millerrealty.com"), None);
	}

	#[test]
	fn own_site_portals_with_a_login_form_are_not_strong() {
		let portal = r#"<p>Sign in to your client portal.</p>
			<form action="https://millerrealty.com/login"><input name="email"><input type="password" name="pw"></form>"#;
		let a = run(
			"Chase Miller <chase@millerrealty.com>",
			"Your documents are ready",
			None,
			Some(portal),
		);
		assert!(!a.strong_evidence(), "{a:?}");
		assert_ne!(a.verdict().0, OutboundAbuseSeverity::High);

		let a = run(
			"Acme Finance <alerts@finance-alert.io>",
			"New statement",
			None,
			Some(
				r#"<form action="https://finance-alert.io/login"><input type="password" name="p"></form>"#,
			),
		);
		assert!(!a.lookalike_from);
		assert!(!a.strong_evidence());

		// A display name alone (no look-alike, form posts home) is not strong.
		let a = run(
			"PayPal Partner Team <team@acme.com>",
			"Sign in",
			None,
			Some(r#"<form action="https://acme.com/login"><input type="password"></form>"#),
		);
		assert!(a.brand_spoof.is_some());
		assert!(!a.strong_evidence());
		// ... but posting the password elsewhere is.
		let a = run(
			"PayPal Partner Team <team@acme.com>",
			"Sign in",
			None,
			Some(r#"<form action="https://collect.example.xyz/p"><input type="password"></form>"#),
		);
		assert!(a.strong_evidence());
	}

	#[test]
	fn security_alerts_with_social_footers_are_clean() {
		let html = r#"<p>We noticed unusual sign-in activity on your account. Please verify your identity.</p>
			<a href="https://acme.com/security">Review activity</a>
			<a href="https://twitter.com/acme">Twitter</a> <a href="https://www.linkedin.com/company/acme">LinkedIn</a>
			<a href="https://apps.apple.com/app/acme/id1">App Store</a>"#;
		for from in [
			"Acme <security@acme.com>",
			"AppleCart <no-reply@apple-cart.io>",
		] {
			let html = html.replace(
				"acme.com/security",
				&format!(
					"{}/security",
					from.split('@').nth(1).unwrap().trim_end_matches('>')
				),
			);
			let a = run(from, "New sign-in", None, Some(&html));
			assert!(a.phrases.is_empty(), "{from}: {a:?}");
			assert_eq!(a.verdict().0, OutboundAbuseSeverity::None, "{from}: {a:?}");
		}
		// A social "redirect" is not a footer.
		let a = run(
			"Acme <security@acme.com>",
			"New sign-in",
			Some(
				"Unusual sign-in activity. Verify your identity: https://l.facebook.com/l.php?u=https%3A%2F%2Fevil.xyz",
			),
			None,
		);
		assert!(!a.phrases.is_empty());
	}

	#[test]
	fn verified_clean_transactional_mail_stays_clean() {
		let cases: Vec<(&str, &str, Option<&str>, String)> = vec![
			(
				"Acme <no-reply@acme.com>",
				"Your invoice",
				None,
				anchor("https://pay.stripe.com/invoice/acct_1/inv_1", "Pay invoice"),
			),
			(
				"Acme <billing@acme.com>",
				"Payment failed",
				Some("Please update your payment details."),
				anchor("https://billing.stripe.com/p/session/x", "https://billing.stripe.com/p/session/x"),
			),
			(
				"Acme News <news@acme.com>",
				"Links of the week",
				None,
				[
					("https://www.google.com/search?q=rust", "Google"),
					("https://www.apple.com/newsroom/", "Apple"),
					("https://news.ycombinator.com/item?id=1", "HN"),
					("https://github.com/acme/repo", "github.com/acme/repo"),
					("https://www.youtube.com/watch?v=1", "Watch"),
				]
				.iter()
				.map(|(h, t)| anchor(h, t))
				.collect(),
			),
			(
				"Acme <news@acme.com>",
				"Join our list",
				None,
				r#"<form action="https://acme.us21.list-manage.com/subscribe/post"><input type="email" name="EMAIL"></form>"#.to_string(),
			),
			(
				"Shop <orders@acme-store.com>",
				"Order confirmed",
				None,
				anchor("https://acme-store.myshopify.com/orders/1", "acme-store.myshopify.com/orders/1"),
			),
			(
				"Acme <noreply@acme-app.firebaseapp.com>",
				"Reset your password",
				None,
				anchor(
					"https://acme-app.firebaseapp.com/__/auth/action?mode=resetPassword&oobCode=x",
					"https://acme-app.firebaseapp.com/__/auth/action?mode=resetPassword&oobCode=x",
				),
			),
			(
				"Acme HR <hr@acme.com>",
				"Interview",
				None,
				anchor("https://teams.microsoft.com/l/meetup-join/19%3a", "Join Microsoft Teams Meeting"),
			),
			(
				"Acme <no-reply@acme.com>",
				"Verify your email",
				Some("Please verify your account to get started."),
				anchor("https://acme.us.auth0.com/u/email-verification?ticket=x", "Verify your account"),
			),
		];
		for (from, subject, text, html) in cases {
			let a = run(from, subject, text, Some(&html));
			assert_eq!(
				a.verdict().0,
				OutboundAbuseSeverity::None,
				"{subject}: {a:?}"
			);
			assert!(!a.strong_evidence(), "{subject}");
		}

		// Multi-phrase dunning is flagged for review, not blocked.
		let a = run(
			"Acme <billing@acme.com>",
			"Payment failed",
			Some(
				"Your payment failed. Please update your payment method within 72 hours or your account will be suspended.",
			),
			Some(&anchor(
				"https://billing.stripe.com/p/session/x",
				"Update payment method",
			)),
		);
		assert_eq!(a.verdict().0, OutboundAbuseSeverity::Medium);
		assert!(!a.strong_evidence());
	}

	#[test]
	fn entities_and_tags() {
		assert_eq!(
			decode_entities("a&amp;b&#46;c&#x2F;&bogus;"),
			"a&b.c/&bogus;"
		);
		assert_eq!(
			strip_tags("<p>Hi&nbsp;<b>there</b></p>\n\n ok"),
			"Hi there ok"
		);
	}
}
