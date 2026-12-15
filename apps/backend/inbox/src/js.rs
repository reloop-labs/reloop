//! The JavaScript string and number semantics the port relies on (the
//! mailparser port, TypeBox's `t.Numeric`, `.slice` / `.length`) (`String#trim`, `/\s/`, `String#length`, `Number(s)`,
//! `Number#toString`, `parseFloat`, Latin-1 "binary" strings). Copied from
//! the tools service (`spam_check::js` and `deliverability_test::js`), as
//! one service never imports another.

/// JS `\s` (WhiteSpace + LineTerminator), also what `String#trim` strips.
pub fn is_ws(c: char) -> bool {
	matches!(
		c,
		'\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
			..='\u{200A}'
				| '\u{2028}'
				| '\u{2029}'
				| '\u{202F}'
				| '\u{205F}'
				| '\u{3000}'
				| '\u{FEFF}'
	)
}

/// The members of JS `\s`, for use inside a `regex` character class (in a
/// Unicode-enabled group).
pub const WS_CLASS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// `String#trim`.
pub fn trim(s: &str) -> &str {
	s.trim_matches(is_ws)
}

/// `String#length` (UTF-16 code units).
pub fn len16(s: &str) -> usize {
	s.chars().map(char::len_utf16).sum()
}

/// `s.slice(0, n)` in UTF-16 units. A surrogate pair straddling `n` is
/// dropped (JS would keep its lone high half).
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

/// `s.slice(0, n)` in UTF-16 units, as an owned string. A surrogate pair
/// cut in half becomes U+FFFD (Rust strings cannot hold the lone half JS
/// keeps).
pub fn slice16_lossy(s: &str, n: usize) -> String {
	if len16(s) <= n {
		return s.to_string();
	}
	let units: Vec<u16> = s.encode_utf16().take(n).collect();
	String::from_utf16_lossy(&units)
}

/// `Number(s)` for a string without surrounding whitespace (callers split on
/// whitespace first): `""` is 0, `NaN` is `None`.
pub fn number(s: &str) -> Option<f64> {
	let s = trim(s);
	if s.is_empty() {
		return Some(0.0);
	}
	match s {
		"Infinity" | "+Infinity" => return Some(f64::INFINITY),
		"-Infinity" => return Some(f64::NEG_INFINITY),
		_ => {}
	}
	let lower = s.to_ascii_lowercase();
	for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
		if let Some(digits) = lower.strip_prefix(prefix) {
			if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
				return None;
			}
			return Some(digits.chars().fold(0.0, |acc, c| {
				acc * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0))
			}));
		}
	}
	// Rust also accepts `inf`/`nan` spellings; JS does not.
	if !s
		.bytes()
		.all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
	{
		return None;
	}
	s.parse::<f64>().ok()
}

/// Largest integer a JS number holds exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `ToIntegerOrInfinity`, as `Array.prototype.slice` applies it to its
/// bounds, clamped to the safe-integer range so `offset + limit` cannot
/// overflow (any larger bound slices the same).
pub fn slice_index(n: f64) -> i64 {
	if n.is_nan() {
		return 0;
	}
	n.trunc().clamp(-MAX_SAFE_INTEGER, MAX_SAFE_INTEGER) as i64
}

/// `Number#toString()` / template-literal formatting of a number.
pub fn number_to_string(x: f64) -> String {
	if x.is_nan() {
		return "NaN".into();
	}
	if x.is_infinite() {
		return if x > 0.0 { "Infinity" } else { "-Infinity" }.into();
	}
	if x == 0.0 {
		return "0".into();
	}
	let negative = x < 0.0;
	// Shortest round-trip digits and exponent, e.g. "1.2345e3".
	let sci = format!("{:e}", x.abs());
	let (mantissa, exponent) = sci.split_once('e').unwrap_or((&sci, "0"));
	let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
	let k = digits.len() as i32;
	let n = exponent.parse::<i32>().unwrap_or(0) + 1;
	let body = if k <= n && n <= 21 {
		format!("{digits}{}", "0".repeat((n - k) as usize))
	} else if 0 < n && n <= 21 {
		format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
	} else if -6 < n && n <= 0 {
		format!("0.{}{digits}", "0".repeat((-n) as usize))
	} else {
		let sign = if n >= 1 { "+" } else { "-" };
		let e = (n - 1).abs();
		if k == 1 {
			format!("{digits}e{sign}{e}")
		} else {
			format!("{}.{}e{sign}{e}", &digits[..1], &digits[1..])
		}
	};
	if negative { format!("-{body}") } else { body }
}

/// `parseFloat`: the longest numeric prefix after leading whitespace, `NaN`
/// when there is none (`"5.2 (spam)"` is 5.2).
pub fn parse_float(s: &str) -> f64 {
	let s = s.trim_start_matches(is_ws);
	let bytes = s.as_bytes();
	let mut i = 0;
	let negative = match bytes.first() {
		Some(b'-') => {
			i = 1;
			true
		}
		Some(b'+') => {
			i = 1;
			false
		}
		_ => false,
	};
	if s[i..].starts_with("Infinity") {
		return if negative {
			f64::NEG_INFINITY
		} else {
			f64::INFINITY
		};
	}
	let start = i;
	let mut int_digits = 0;
	while i < bytes.len() && bytes[i].is_ascii_digit() {
		i += 1;
		int_digits += 1;
	}
	let mut frac_digits = 0;
	if i < bytes.len() && bytes[i] == b'.' {
		let mut j = i + 1;
		while j < bytes.len() && bytes[j].is_ascii_digit() {
			j += 1;
			frac_digits += 1;
		}
		if int_digits > 0 || frac_digits > 0 {
			i = j;
		}
	}
	if int_digits == 0 && frac_digits == 0 {
		return f64::NAN;
	}
	if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
		let mut j = i + 1;
		if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
			j += 1;
		}
		let exp_start = j;
		while j < bytes.len() && bytes[j].is_ascii_digit() {
			j += 1;
		}
		if j > exp_start {
			i = j;
		}
	}
	let value: f64 = s[start..i].parse().unwrap_or(f64::NAN);
	if negative { -value } else { value }
}

/// A byte string as JS sees it after `buffer.toString("binary")`.
pub fn latin1(bytes: &[u8]) -> String {
	bytes.iter().map(|&b| char::from(b)).collect()
}

/// `Buffer.from(s, "binary")`: each UTF-16 unit's low byte.
pub fn binary_bytes(s: &str) -> Vec<u8> {
	s.encode_utf16().map(|unit| (unit & 0xff) as u8).collect()
}

/// `Buffer.from(s, "binary").toString()`: a Latin-1 string's bytes read as
/// UTF-8 (invalid sequences become U+FFFD).
pub fn binary_to_utf8(s: &str) -> String {
	String::from_utf8_lossy(&binary_bytes(s)).into_owned()
}

/// JS `\b` boundary test between two characters (ASCII word characters).
pub fn is_word(c: Option<char>) -> bool {
	c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn number_matches_unary_plus() {
		assert_eq!(number("12"), Some(12.0));
		assert_eq!(number(" 7 "), Some(7.0));
		assert_eq!(number("0x10"), Some(16.0));
		assert_eq!(number("0b101"), Some(5.0));
		assert_eq!(number("1e2"), Some(100.0));
		assert_eq!(number("-Infinity"), Some(f64::NEG_INFINITY));
		assert_eq!(number(" "), Some(0.0));
		assert_eq!(number("inf"), None);
		assert_eq!(number("NaN"), None);
		assert_eq!(number("1a"), None);
		assert_eq!(number("0x"), None);
		assert_eq!(number("1_000"), None);
	}

	#[test]
	fn utf16_length_and_slices() {
		assert_eq!(len16("a😀"), 3);
		assert_eq!(slice16("a😀b", 2), "a");
		assert_eq!(slice16_lossy("a😀b", 2), "a\u{FFFD}");
		assert_eq!(slice16_lossy("abc", 5), "abc");
	}

	#[test]
	fn parse_float_takes_the_numeric_prefix() {
		assert_eq!(parse_float("-1.2"), -1.2);
		assert_eq!(parse_float("  5.2 (spam)"), 5.2);
		assert_eq!(parse_float(".5"), 0.5);
		assert!(parse_float("abc").is_nan());
		assert!(parse_float("").is_nan());
	}

	#[test]
	fn binary_strings_round_trip_bytes() {
		let raw = "Café".as_bytes();
		let s = latin1(raw);
		assert_eq!(s, "CafÃ©");
		assert_eq!(binary_to_utf8(&s), "Café");
	}
}
