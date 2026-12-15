//! JavaScript string semantics the TS service relied on, in one place:
//! `String.prototype.trim`, `\s` in a regex, and `length` / `slice` counted
//! in UTF-16 units, and `Date#toISOString`.

use chrono::{DateTime, SecondsFormat, Utc};

/// JS `String.prototype.trim`.
pub use reloop_service::scope::js_trim;

/// One character of JS `\s` (the class [`JS_WS`] spells out).
pub use reloop_service::email_address::is_js_whitespace;

/// The characters of JavaScript's `\s` class (ECMAScript white space and
/// line terminators), for use inside a regex character class (`[{JS_WS}]`).
/// Rust's `\s` differs (it has U+0085, lacks U+FEFF).
pub const JS_WS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// JS `String#length` (UTF-16 code units).
pub use reloop_service::email_address::js_length;

/// `Date.prototype.toISOString()`: UTC, millisecond precision.
pub fn to_iso_string(at: DateTime<Utc>) -> String {
	at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `new Date().toISOString()`.
pub fn now_iso() -> String {
	to_iso_string(Utc::now())
}

/// `s.slice(0, n)` in UTF-16 units. A surrogate pair straddling `n` is
/// dropped (JS would keep its lone high half, which Rust strings cannot
/// hold and Postgres rejects).
pub fn slice16(s: &str, n: usize) -> &str {
	let mut units = 0;
	for (index, c) in s.char_indices() {
		units += c.len_utf16();
		if units > n {
			return &s[..index];
		}
	}
	s
}

#[cfg(test)]
mod tests {
	use regex::Regex;

	use super::*;

	#[test]
	fn js_string_helpers() {
		assert_eq!(js_trim("\u{feff} a b\u{a0}\n"), "a b");
		assert_eq!(js_length("a😀"), 3);
		assert_eq!(slice16("abcdef", 3), "abc");
		assert_eq!(slice16("ab", 3), "ab");
		assert_eq!(slice16("a\u{1F600}b", 2), "a");
		assert_eq!(slice16("a\u{1F600}b", 3), "a\u{1F600}");
		assert_eq!(slice16("ab😀c", 3), "ab");
	}

	#[test]
	fn js_ws_is_the_js_space_class() {
		let ours = Regex::new(&format!("^[{JS_WS}]+$")).unwrap();
		let shared = Regex::new(&format!("^{}+$", reloop_send::template_vars::JS_SPACE)).unwrap();
		for c in (0u32..0x3100)
			.chain([0xFEFF, 0x85])
			.filter_map(char::from_u32)
		{
			let s = c.to_string();
			assert_eq!(ours.is_match(&s), shared.is_match(&s), "{c:?}");
			assert_eq!(ours.is_match(&s), js_trim(&s).is_empty(), "{c:?}");
		}
	}
}
