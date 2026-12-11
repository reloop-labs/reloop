//! Template slugs (`utils/slug.ts`): the org-unique handle a template is sent
//! by, e.g. `welcome-email`. The pure rules are here; the lookups that pick a
//! free slug are in `db.rs`.

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

pub const TEMPLATE_SLUG_MAX_LENGTH: usize = 128;
pub const TEMPLATE_SLUG_PATTERN: &str = "^[a-z0-9]+(?:-[a-z0-9]+)*$";
/// Room left for a `-N` suffix so generated slugs never exceed the column.
const BASE_MAX_LENGTH: usize = TEMPLATE_SLUG_MAX_LENGTH - 8;

static SLUG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(TEMPLATE_SLUG_PATTERN).unwrap());

/// `"Welcome Email 🎉"` → `"welcome-email"`: NFKD, combining marks
/// (U+0300–U+036F) dropped, lowercased, runs of anything but `a-z0-9`
/// replaced by one dash, cut to 120 characters, outer dashes trimmed.
pub fn to_template_slug(name: &str) -> String {
	let lowered: String = name
		.nfkd()
		.filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
		.collect::<String>()
		.to_lowercase();
	let mut slug = String::with_capacity(lowered.len().min(BASE_MAX_LENGTH));
	let mut in_gap = false;
	for c in lowered.chars() {
		if c.is_ascii_lowercase() || c.is_ascii_digit() {
			slug.push(c);
			in_gap = false;
		} else if !in_gap {
			slug.push('-');
			in_gap = true;
		}
		if slug.len() >= BASE_MAX_LENGTH {
			break;
		}
	}
	slug.truncate(BASE_MAX_LENGTH);
	let slug = slug.trim_matches('-');
	if slug.is_empty() {
		"template".into()
	} else {
		slug.to_string()
	}
}

pub fn is_valid_template_slug(slug: &str) -> bool {
	slug.len() <= TEMPLATE_SLUG_MAX_LENGTH && SLUG_RE.is_match(slug)
}

/// True when `slug` is `base` or `base-N`, i.e. still the generated one.
pub fn is_generated_slug_for(slug: &str, name: &str) -> bool {
	let base = to_template_slug(name);
	slug == base
		|| slug
			.strip_prefix(base.as_str())
			.and_then(|rest| rest.strip_prefix('-'))
			.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The first of `base`, `base-2`, `base-3`, ... not in `taken`.
pub fn first_free(base: &str, taken: &[String]) -> String {
	let is_taken = |candidate: &str| taken.iter().any(|t| t == candidate);
	if !is_taken(base) {
		return base.to_string();
	}
	(2..)
		.map(|n| format!("{base}-{n}"))
		.find(|candidate| !is_taken(candidate))
		.expect("an unbounded range always finds a free suffix")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn lowercases_and_dash_joins_words() {
		assert_eq!(to_template_slug("Welcome Email"), "welcome-email");
		assert_eq!(
			to_template_slug("  Order  Confirmation!! "),
			"order-confirmation"
		);
	}

	#[test]
	fn strips_accents_and_symbols() {
		assert_eq!(
			to_template_slug("Café Ünïcode 🎉 Promo"),
			"cafe-unicode-promo"
		);
	}

	#[test]
	fn falls_back_when_nothing_is_left() {
		assert_eq!(to_template_slug("🎉🎉"), "template");
		assert_eq!(to_template_slug(""), "template");
	}

	#[test]
	fn leaves_room_for_a_suffix_and_never_ends_in_a_dash() {
		let slug = to_template_slug(&format!("{} b", "a".repeat(119)));
		assert!(slug.len() <= 120);
		assert!(!slug.ends_with('-'));
		assert!(is_valid_template_slug(&format!("{slug}-99")));
		// Long names stop early instead of building the whole string.
		assert_eq!(to_template_slug(&"x ".repeat(10_000)).len(), 119);
	}

	#[test]
	fn always_produces_a_valid_slug() {
		for name in [
			"Welcome Email",
			"--x--",
			"A_B.C",
			"Untitled (Copy)",
			"İstanbul",
			"ＡＢＣ",
		] {
			assert!(is_valid_template_slug(&to_template_slug(name)), "{name}");
		}
		// NFKD folds compatibility characters, as `normalize("NFKD")`.
		assert_eq!(to_template_slug("ＡＢＣ"), "abc");
		assert_eq!(to_template_slug("İstanbul"), "istanbul");
	}

	#[test]
	fn rejects_uppercase_underscores_and_stray_dashes() {
		assert!(is_valid_template_slug("welcome-email"));
		assert!(!is_valid_template_slug("Welcome"));
		assert!(!is_valid_template_slug("welcome_email"));
		assert!(!is_valid_template_slug("-welcome"));
		assert!(!is_valid_template_slug("welcome--email"));
		assert!(!is_valid_template_slug(""));
		assert!(!is_valid_template_slug(&"a".repeat(129)));
		assert!(is_valid_template_slug(&"a".repeat(128)));
	}

	#[test]
	fn matches_the_base_slug_and_numbered_variants() {
		assert!(is_generated_slug_for("untitled", "Untitled"));
		assert!(is_generated_slug_for("untitled-7", "Untitled"));
	}

	#[test]
	fn does_not_match_a_hand_picked_slug() {
		assert!(!is_generated_slug_for("onboarding", "Untitled"));
		assert!(!is_generated_slug_for("untitled-v2", "Untitled"));
		assert!(!is_generated_slug_for("untitled-", "Untitled"));
	}

	#[test]
	fn first_free_numbers_from_two() {
		let taken = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
		assert_eq!(first_free("welcome", &taken(&[])), "welcome");
		assert_eq!(first_free("welcome", &taken(&["welcome-2"])), "welcome");
		assert_eq!(
			first_free("welcome", &taken(&["welcome", "welcome-2", "welcome-4"])),
			"welcome-3"
		);
	}
}
