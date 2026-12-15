//! Pure risk signals for a sending domain (`@reloop/db/domain-risk`). No DB
//! or network: callers pass the registrar age (`domain.registered_at`) and
//! the disposable matcher. Registrable domains and public suffixes come
//! from [`super::psl`], which matches `tldts`.

use std::sync::LazyLock;

use chrono::NaiveDateTime;
use regex::Regex;

use super::psl;
use crate::spam_risk::RiskSignal;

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

/// TLDs with outsized abuse share (Spamhaus / Interisle reports).
pub const RISKY_TLDS: &[&str] = &[
	"xyz", "top", "click", "zip", "mov", "tk", "ml", "ga", "cf", "gq", "buzz", "rest", "cfd",
	"sbs", "icu", "monster", "cyou", "lol", "quest", "bond", "shop", "online", "site", "live",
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

/// The registrable domain (`getDomain ?? domain`), its public suffix
/// (`getPublicSuffix ?? ""`) and the label left of the suffix.
fn split(domain: &str) -> (String, String, String) {
	let registrable = psl::registrable_domain(domain).unwrap_or_else(|| domain.to_string());
	let suffix = psl::public_suffix(domain).unwrap_or_default();
	let label = if suffix.is_empty() {
		registrable.clone()
	} else {
		drop_last_chars(&registrable, suffix.chars().count() + 1).to_string()
	};
	(registrable, suffix, label)
}

/// `findLookalikeBrand`: the brand a domain imitates, if any. The brand's
/// own domain (`paypal.com`) is not a look-alike; only the registrable label
/// is compared.
pub fn find_lookalike_brand(domain: &str) -> Option<&'static str> {
	let (_, _, raw_label) = split(domain);
	let raw: String = raw_label
		.to_lowercase()
		.chars()
		.filter(|c| c.is_ascii_lowercase())
		.collect();
	let label = normalise_label(&raw_label);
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

/// `looksRandom`: `"xk7q9ffz2"` → true, `"acmecorp"` → false.
pub fn looks_random(label: &str) -> bool {
	let alnum: Vec<char> = label
		.to_lowercase()
		.chars()
		.filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
		.collect();
	if alnum.len() < 8 {
		return false;
	}
	let len = alnum.len() as f64;
	let digits = alnum.iter().filter(|c| c.is_ascii_digit()).count() as f64;
	let vowels = alnum
		.iter()
		.filter(|c| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y'))
		.count() as f64;
	digits / len > 0.3 || vowels / len < 0.2
}

/// `scoreDomainRisk`.
pub fn score_domain_risk(
	domain: &str,
	registered_at: Option<NaiveDateTime>,
	now: NaiveDateTime,
	is_disposable: impl Fn(&str) -> bool,
) -> Vec<RiskSignal> {
	let mut signals = Vec::new();
	let (registrable, suffix, _) = split(domain);
	let registrable = registrable.to_lowercase();
	let label = if suffix.is_empty() {
		registrable.clone()
	} else {
		drop_last_chars(&registrable, suffix.chars().count() + 1).to_string()
	};

	if is_disposable(&registrable) {
		signals.push(RiskSignal::new(
			"disposable_domain",
			40,
			format!("{registrable} is on the disposable-domain list"),
		));
	}

	if let Some(brand) = find_lookalike_brand(domain) {
		signals.push(RiskSignal::new(
			"brand_lookalike",
			40,
			format!("{registrable} imitates \"{brand}\""),
		));
	}

	match registered_at {
		Some(registered_at) => {
			let age_days = (now - registered_at)
				.num_milliseconds()
				.div_euclid(86_400_000);
			if age_days < 7 {
				signals.push(RiskSignal::new(
					"domain_age_lt_7d",
					20,
					format!("Registered {age_days} day(s) ago"),
				));
			} else if age_days < 30 {
				signals.push(RiskSignal::new(
					"domain_age_lt_30d",
					10,
					format!("Registered {age_days} days ago"),
				));
			}
		}
		None => signals.push(RiskSignal::new(
			"domain_age_unknown",
			5,
			"Registrar age unknown (RDAP lookup missing)",
		)),
	}

	let tld = suffix.rsplit('.').next().unwrap_or_default();
	if RISKY_TLDS.contains(&tld) {
		signals.push(RiskSignal::new(
			"risky_tld",
			10,
			format!(".{tld} has a high abuse rate"),
		));
	}

	if looks_random(&label) {
		signals.push(RiskSignal::new(
			"random_name",
			10,
			format!("\"{label}\" looks machine-generated"),
		));
	}

	signals
}

/// `matchDisposable(registrable).match !== null`.
pub fn is_disposable(registrable: &str) -> bool {
	email_validation::match_disposable(registrable)
		.matched
		.is_some()
}

#[cfg(test)]
mod tests {
	use chrono::{Duration, NaiveDate};

	use super::*;

	fn now() -> NaiveDateTime {
		NaiveDate::from_ymd_opt(2026, 10, 16)
			.unwrap()
			.and_hms_opt(12, 0, 0)
			.unwrap()
	}

	fn ids(signals: &[RiskSignal]) -> Vec<&str> {
		signals.iter().map(|s| s.id.as_str()).collect()
	}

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

	#[test]
	fn detects_random_names() {
		assert!(looks_random("xk7q9ffz2"));
		assert!(!looks_random("acmecorp"));
		assert!(!looks_random("short"));
	}

	#[test]
	fn scores_a_risky_domain() {
		let signals = score_domain_risk(
			"paypa1-login.xyz",
			Some(now() - Duration::days(2)),
			now(),
			|_| false,
		);
		assert_eq!(
			ids(&signals),
			vec!["brand_lookalike", "domain_age_lt_7d", "risky_tld"]
		);
		assert_eq!(signals[0].detail, "paypa1-login.xyz imitates \"paypal\"");
		assert_eq!(signals[1].detail, "Registered 2 day(s) ago");
	}

	#[test]
	fn scores_unknown_age_disposable_and_random() {
		let signals =
			score_domain_risk("mail.XK7Q9FFZ2.com", None, now(), |d| d == "xk7q9ffz2.com");
		assert_eq!(
			ids(&signals),
			vec!["disposable_domain", "domain_age_unknown", "random_name"]
		);
		assert_eq!(signals[2].detail, "\"xk7q9ffz2\" looks machine-generated");
	}

	#[test]
	fn an_established_domain_has_no_signals() {
		let signals = score_domain_risk(
			"acme.com",
			Some(now() - Duration::days(400)),
			now(),
			is_disposable,
		);
		assert!(signals.is_empty());
		let month = score_domain_risk(
			"acme.com",
			Some(now() - Duration::days(10)),
			now(),
			is_disposable,
		);
		assert_eq!(month[0].detail, "Registered 10 days ago");
	}

	#[test]
	fn matches_the_disposable_catalogue() {
		assert!(is_disposable("mailinator.com"));
		assert!(!is_disposable("acme.com"));
	}
}
