//! Input cleanup (`cleanDomainInput`, `toRegistrableDomain`) and lookalike
//! permutations (`generate-candidates.ts`).

use std::net::IpAddr;

use ordered::OrderedMap;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::psl;
use crate::routes::tools::temp_email_checker::js::{js_len, js_trim};

const POPULAR_TLDS: [&str; 10] = [
	"com", "net", "org", "io", "co", "app", "ai", "xyz", "info", "online",
];
const SUFFIXES: [&str; 8] = [
	"login", "secure", "support", "pay", "account", "verify", "mail", "sso",
];
const PREFIXES: [&str; 7] = ["login", "secure", "support", "pay", "verify", "mail", "sso"];

/// Cyrillic letters that look like Latin ones.
fn cyrillic_lookalike(c: char) -> Option<char> {
	match c {
		'a' => Some('\u{0430}'),
		'e' => Some('\u{0435}'),
		'o' => Some('\u{043e}'),
		'c' => Some('\u{0441}'),
		'p' => Some('\u{0440}'),
		_ => None,
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Trick {
	Tld,
	Affix,
	Typo,
	Homoglyph,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
	/// ASCII / punycode, e.g. `acme-login.com` or `xn--cme-7cd.com`.
	pub name: String,
	/// The Unicode form for IDN homoglyphs.
	pub unicode_name: Option<String>,
	pub trick: Trick,
}

/// Characters a WHATWG host cannot contain, or that make `new URL` read
/// something other than a host (userinfo, port, path).
fn breaks_url_host(text: &str) -> bool {
	text.chars().any(|c| {
		c.is_whitespace()
			|| matches!(
				c,
				'@' | ':' | '/' | '\\' | '?' | '#' | '[' | ']' | '%' | '<' | '>' | '^' | '|' | '\0'
			)
	})
}

/// Node's `domainToASCII(input) || input` for an already lowercased name:
/// ASCII input is returned as is (Node only lowercases or rejects it);
/// Unicode input goes through IDNA (UTS 46), falling back to the input.
fn domain_to_ascii_or_input(input: &str) -> String {
	if input.is_ascii() || breaks_url_host(input) {
		return input.to_string();
	}
	let core = input.trim_end_matches('.');
	let dots = &input[core.len()..];
	let ascii = reloop_dns::name::normalize_domain(core);
	if ascii == core || !ascii.is_ascii() {
		return input.to_string();
	}
	format!("{ascii}{dots}")
}

/// `cleanDomainInput`: lowercase, no `http(s)://`, nothing from the first
/// `/`, `?` or `#`, no trailing dot, IDNs as punycode.
pub fn clean_domain_input(raw: &str) -> String {
	let mut input = js_trim(raw).to_lowercase();
	for scheme in ["http://", "https://"] {
		if let Some(rest) = input.strip_prefix(scheme) {
			input = rest.to_string();
			break;
		}
	}
	if let Some(cut) = input.find(['/', '?', '#']) {
		input.truncate(cut);
	}
	if input.ends_with('.') {
		input.pop();
	}
	if input.parse::<IpAddr>().is_ok() {
		return input;
	}
	domain_to_ascii_or_input(&input)
}

pub const INVALID_DOMAIN: &str = "Please enter a valid domain name (e.g. acme.com). An IP address does not have registration age.";

/// `toRegistrableDomain`: `(registrable domain, cleaned input)`, or the TS
/// error message for empty input and IP addresses.
pub fn to_registrable_domain(raw: &str) -> Result<(String, String), &'static str> {
	let cleaned = clean_domain_input(raw);
	if cleaned.is_empty() || cleaned.parse::<IpAddr>().is_ok() {
		return Err(INVALID_DOMAIN);
	}
	let registrable = psl::registrable_domain(&cleaned).unwrap_or_else(|| cleaned.clone());
	Ok((registrable, cleaned))
}

/// `new URL("http://" + name).hostname` for an IDN candidate, when it
/// becomes punycode.
fn idn_to_ascii(unicode: &str) -> Option<String> {
	if breaks_url_host(unicode) {
		return None;
	}
	let ascii = reloop_dns::name::normalize_domain(unicode);
	// `normalize_domain` returns its input when IDNA fails (`new URL` throws).
	if !ascii.is_ascii() {
		return None;
	}
	// A last label that is a number makes the WHATWG parser read an IPv4
	// address, which fails for these names.
	let last = ascii.rsplit('.').next().unwrap_or_default();
	if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) {
		return None;
	}
	ascii.starts_with("xn--").then_some(ascii)
}

/// `generateLookalikeCandidates(registrableDomain, max)`, in the same order.
pub fn generate(registrable_domain: &str, max: usize) -> Vec<Candidate> {
	let clean = js_trim(&registrable_domain.to_lowercase()).to_string();
	let tld = psl::public_suffix(&clean)
		.filter(|suffix| !suffix.is_empty())
		.unwrap_or_else(|| "com".to_string());
	let base = clean
		.strip_suffix(&format!(".{tld}"))
		.unwrap_or(&clean)
		.to_string();

	let mut out = OrderedMap::default();
	// Later inserts never displace earlier ones, so once `max` names are in
	// the rest can't change the result (TS built all, then sliced).
	let mut add = |name: String, trick: Trick, unicode_name: Option<String>| {
		if out.len() >= max {
			return;
		}
		let name = js_trim(&name.to_lowercase()).to_string();
		if name != clean {
			out.insert_if_absent(name, trick, unicode_name);
		}
	};

	for alt in POPULAR_TLDS {
		if alt != tld {
			add(format!("{base}.{alt}"), Trick::Tld, None);
		}
	}
	for suffix in SUFFIXES {
		add(format!("{base}-{suffix}.{tld}"), Trick::Affix, None);
	}
	for prefix in PREFIXES {
		add(format!("{prefix}-{base}.{tld}"), Trick::Affix, None);
	}

	let chars: Vec<char> = base.chars().collect();
	let joined = |chars: &[char]| chars.iter().collect::<String>();
	if js_len(&base) > 3 {
		for i in 0..chars.len() {
			let mut omitted = chars.clone();
			omitted.remove(i);
			add(format!("{}.{tld}", joined(&omitted)), Trick::Typo, None);
		}
	}
	for i in 0..chars.len() {
		let mut duplicated = chars.clone();
		duplicated.insert(i, chars[i]);
		add(format!("{}.{tld}", joined(&duplicated)), Trick::Typo, None);
	}
	for i in 0..chars.len().saturating_sub(1) {
		let mut swapped = chars.clone();
		swapped.swap(i, i + 1);
		add(format!("{}.{tld}", joined(&swapped)), Trick::Typo, None);
	}

	if base.contains('m') {
		add(
			format!("{}.{tld}", base.replace('m', "rn")),
			Trick::Homoglyph,
			None,
		);
	}
	if base.contains("rn") {
		add(
			format!("{}.{tld}", base.replace("rn", "m")),
			Trick::Homoglyph,
			None,
		);
	}
	if base.contains('l') {
		add(
			format!("{}.{tld}", base.replace('l', "1")),
			Trick::Homoglyph,
			None,
		);
		add(
			format!("{}.{tld}", base.replace('l', "i")),
			Trick::Homoglyph,
			None,
		);
	}
	if base.contains('o') {
		add(
			format!("{}.{tld}", base.replace('o', "0")),
			Trick::Homoglyph,
			None,
		);
	}
	for i in 0..chars.len() {
		if let Some(lookalike) = cyrillic_lookalike(chars[i]) {
			let mut unicode = chars.clone();
			unicode[i] = lookalike;
			let unicode_domain = format!("{}.{tld}", joined(&unicode));
			if let Some(ascii) = idn_to_ascii(&unicode_domain) {
				add(ascii, Trick::Homoglyph, Some(unicode_domain));
			}
		}
	}

	out.into_values()
}

/// A tiny insertion-ordered map (JS `Map` semantics: the first insert of a
/// key keeps its position and value).
mod ordered {
	use std::collections::HashSet;

	use super::{Candidate, Trick};

	#[derive(Default)]
	pub struct OrderedMap {
		seen: HashSet<String>,
		values: Vec<Candidate>,
	}

	impl OrderedMap {
		pub fn insert_if_absent(
			&mut self,
			name: String,
			trick: Trick,
			unicode_name: Option<String>,
		) {
			if self.seen.insert(name.clone()) {
				self.values.push(Candidate {
					name,
					unicode_name,
					trick,
				});
			}
		}

		pub fn len(&self) -> usize {
			self.values.len()
		}

		pub fn into_values(self) -> Vec<Candidate> {
			self.values
		}
	}
}
