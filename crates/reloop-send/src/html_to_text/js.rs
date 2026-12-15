//! The JavaScript string and number semantics html-to-text relies on
//! (`String#trim`'s white space, `String#length`, `Number(s)`,
//! `Number#toString`), copied from the tools service's `spam_check::js`.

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

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn trims_like_js() {
		assert_eq!(trim("\u{FEFF}\u{A0} a b \u{3000}"), "a b");
		assert_eq!(trim("\u{85}a"), "\u{85}a");
		assert_eq!(len16("a😀"), 3);
		assert_eq!(slice16("ab😀c", 3), "ab");
		assert_eq!(slice16("ab😀c", 4), "ab😀");
		assert_eq!(slice16("abc", 30), "abc");
	}

	#[test]
	fn numbers_parse_and_print_like_js() {
		assert_eq!(number(""), Some(0.0));
		assert_eq!(number("0x10"), Some(16.0));
		assert_eq!(number("12px"), None);
		assert_eq!(number_to_string(128.0), "128");
		assert_eq!(number_to_string(1e21), "1e+21");
		assert_eq!(number_to_string(f64::NAN), "NaN");
	}
}
