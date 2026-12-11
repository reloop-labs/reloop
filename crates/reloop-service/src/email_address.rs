//! Contact email addresses: the canonical (stored) form and the loose shape
//! check the TS models used.
//!
//! Every contact write stores [`normalize`]d addresses, because mail's
//! send-time suppression check and the campaign audience resolver look
//! addresses up lowercased: a block or bounce stored as `Bob@X.com` would
//! otherwise never suppress a send to `bob@x.com`, and the case-sensitive
//! `unique(email, organization_id)` would let both spellings coexist.

use serde_json::Value;

use crate::scope::js_trim;

/// The column (and TypeBox `maxLength`) limit, in UTF-16 code units.
pub const MAX_EMAIL_LENGTH: usize = 255;

/// `normalizeEmail`: JS `trim()` then `toLowerCase()`.
pub fn normalize(email: &str) -> String {
	js_trim(email).to_lowercase()
}

/// `normalizeEmailList`: the strings of `list`, normalized, blanks dropped.
pub fn normalize_list<'a>(list: impl IntoIterator<Item = &'a Value>) -> Vec<String> {
	list.into_iter()
		.filter_map(Value::as_str)
		.map(normalize)
		.filter(|e| !e.is_empty())
		.collect()
}

/// The models' loose pattern `^[^\s@]+@[^\s@]+\.[^\s@]+$` with JavaScript's
/// `\s`: one `@`, no white space, a non-empty local part, and a `.` in the
/// domain with something on both sides. Length is checked separately
/// ([`js_length`]).
pub fn is_valid(email: &str) -> bool {
	if email.chars().any(is_js_whitespace) {
		return false;
	}
	let Some((local, domain)) = email.split_once('@') else {
		return false;
	};
	if local.is_empty() || domain.contains('@') {
		return false;
	}
	// `[^\s@]+\.[^\s@]+`: some `.` that is neither first nor last.
	domain
		.char_indices()
		.any(|(i, c)| c == '.' && i > 0 && i + 1 < domain.len())
}

/// JavaScript's `\s` (ECMAScript white space and line terminators).
pub fn is_js_whitespace(c: char) -> bool {
	matches!(
		c,
		'\u{9}'..='\u{d}'
			| ' ' | '\u{a0}'
			| '\u{1680}'
			| '\u{2000}'..='\u{200a}'
			| '\u{2028}'
			| '\u{2029}'
			| '\u{202f}'
			| '\u{205f}'
			| '\u{3000}'
			| '\u{feff}'
	)
}

/// `String#length`: UTF-16 code units, what TypeBox's `maxLength` counts.
pub fn js_length(value: &str) -> usize {
	value.encode_utf16().count()
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn normalizes_like_ts() {
		assert_eq!(normalize("  Bob@X.COM\u{feff}"), "bob@x.com");
		assert_eq!(normalize("\u{a0}ÉLISE@Exemple.fr\n"), "élise@exemple.fr");
		// U+0085 is not JS white space, so it stays.
		assert_eq!(normalize("\u{85}A@b.c"), "\u{85}a@b.c");
	}

	#[test]
	fn normalize_list_drops_non_strings_and_blanks() {
		let list = json!(["A@B.c", 5, null, "  ", " x@Y.z "]);
		assert_eq!(
			normalize_list(list.as_array().unwrap()),
			vec!["a@b.c", "x@y.z"]
		);
	}

	#[test]
	fn loose_pattern_matches_the_ts_regex() {
		for ok in [
			"a@b.c",
			"john.doe@example.com",
			"x@sub.domain.io",
			"a@b..c",
			"a@.b.c",
			"weird!#$%@ex-ample.co.uk",
			"ü@ñ.de",
		] {
			assert!(is_valid(ok), "{ok}");
		}
		for bad in [
			"",
			"a",
			"@b.c",
			"a@",
			"a@b",
			"a@b.",
			"a@.c",
			"a@@b.c",
			"a@b@c.d",
			"a b@c.d",
			"a@b.c ",
			"a@b.c\u{feff}",
			"a@b.c\u{2028}",
			"a\t@b.c",
		] {
			assert!(!is_valid(bad), "{bad:?}");
		}
	}

	#[test]
	fn length_counts_utf16_units() {
		assert_eq!(js_length("abc"), 3);
		assert_eq!(js_length("é"), 1);
		assert_eq!(js_length("😀"), 2);
	}
}
