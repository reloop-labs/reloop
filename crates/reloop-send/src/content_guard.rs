//! The content checks of `lib/outbound-guard.ts` that both send paths run:
//! the display-name brand-spoof blocklist (defence 3) and the URL shortener
//! and domain blocklist (defence 4). Moved here from the mail API's
//! `guards::outbound` so SMTP submissions (log-incoming) get the same
//! checks with the same error texts. The mail API re-exports them.
//!
//! Env, read once as in TS: `BRAND_BLOCKLIST=name1,name2` appends to the
//! brand blocklist, `BLOCKED_DOMAINS=evil.com,...` to the domain blocklist.
//!
//! JS string semantics kept: `trim` is JS `trim`, `\s` is JS `\s`, `\b` is
//! ASCII-only, and the `i` flag folds ASCII only for ASCII letters.

use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;
use reloop_service::{ApiError, scope::js_trim};

/// One character of JS `\s` (without line terminators handled apart),
/// spelled out for a regex character class (`[{JS_WS}]`).
const JS_WS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// `(process.env.X ?? "").split(",").map(s => s.trim().toLowerCase()).filter(Boolean)`.
fn env_list_lower(name: &str) -> Vec<String> {
	std::env::var(name)
		.unwrap_or_default()
		.split(',')
		.map(|s| js_trim(s).to_lowercase())
		.filter(|s| !s.is_empty())
		.collect()
}

// ─── Display-name brand-spoof blocklist ──────────────────────────────────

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
static ANGLE_BARE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"<([^<>]+)>").expect("valid regex"));

/// `extractDisplayName`: the display name of `"Name <a@b.com>"`, without
/// edge quotes; empty for a bare address.
pub fn extract_display_name(from: &str) -> String {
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

/// `extractDomain`: the part after the last `@` of the (angle) address,
/// trimmed and lowercased; empty without an `@`.
pub fn extract_domain(address: &str) -> String {
	let bare = ANGLE_BARE
		.captures(address)
		.and_then(|c| c.get(1))
		.map_or(address, |m| m.as_str());
	match bare.rfind('@') {
		Some(at) => js_trim(&bare[at + 1..]).to_lowercase(),
		None => String::new(),
	}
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

// ─── URL shortener + domain blocklist ────────────────────────────────────

/// Known URL-shortening / link-obfuscation services used by phishers.
pub const SHORTENER_DOMAINS: &[&str] = &[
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

/// Ported from the mail API's `guards::outbound` tests.
#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn extract_hostname_matches_url_hostname() {
		assert_eq!(extract_hostname("https://www.Bit.ly/x?y=1"), "bit.ly");
		assert_eq!(extract_hostname("http://t.me:8080/a"), "t.me");
		assert_eq!(extract_hostname("not a url"), "");
		assert_eq!(extract_hostname("https://wwwx.com"), "wwwx.com");
	}

	#[test]
	fn display_name_blocks_brand_impersonation() {
		let err =
			assert_display_name_not_spoofed("PayPal Support <help@excaliclaw.com>").unwrap_err();
		assert_eq!(err.status, 400);
		assert_eq!(err.body.message, "Sender display name not permitted");
		assert_eq!(
			err.body.why.as_deref(),
			Some("The display name \"PayPal Support\" resembles the protected brand \"paypal\"")
		);
		assert!(assert_display_name_not_spoofed("UPS <track@startups.io>").is_err());
	}

	#[test]
	fn display_name_allows_own_brand_role_names_and_bare_addresses() {
		assert!(assert_display_name_not_spoofed("Stripe <notify@stripe.com>").is_ok());
		assert!(assert_display_name_not_spoofed("Acme Support <a@acme.com>").is_ok());
		assert!(assert_display_name_not_spoofed("Pineapple Inc <a@x.com>").is_ok());
		assert!(assert_display_name_not_spoofed("a@x.com").is_ok());
	}

	#[test]
	fn shortener_and_clean_urls() {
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
	fn extract_domain_reads_the_angle_address() {
		assert_eq!(extract_domain("Acme <Billing@Acme.COM>"), "acme.com");
		assert_eq!(extract_domain("nobody"), "");
	}
}
