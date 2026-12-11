//! JavaScript-compatible helpers for the content and domain tools (spam
//! check, blocklist, BIMI, domain age and reputation), so the port produces
//! the strings and numbers the TS service did: `String#trim`, `/\s/`,
//! `String#length`, `Math.round`, `Number(s)` and `Number#toString`.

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

/// Converts increasing byte offsets of one string to UTF-16 offsets without
/// rescanning from the start each time.
pub struct Utf16Cursor<'a> {
	text: &'a str,
	ascii: bool,
	byte: usize,
	unit: usize,
}

impl<'a> Utf16Cursor<'a> {
	pub fn new(text: &'a str) -> Self {
		Self {
			text,
			ascii: text.is_ascii(),
			byte: 0,
			unit: 0,
		}
	}

	/// UTF-16 offset of `byte` (a char boundary, not before the last call's).
	pub fn at(&mut self, byte: usize) -> usize {
		if byte < self.byte {
			self.byte = 0;
			self.unit = 0;
		}
		if self.ascii {
			return byte;
		}
		self.unit += len16(&self.text[self.byte..byte]);
		self.byte = byte;
		self.unit
	}
}

/// `Math.round`: halves round towards +∞.
pub fn round(x: f64) -> f64 {
	(x + 0.5).floor()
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

/// `Number#toLocaleString()` in `en-US` for a non-negative integer
/// (`12,345`).
pub fn locale_integer(n: i64) -> String {
	let digits = n.unsigned_abs().to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3);
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	if n < 0 { format!("-{out}") } else { out }
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn trims_like_js() {
		assert_eq!(trim("\u{FEFF}\u{A0} a b \u{3000}"), "a b");
		// U+0085 (NEL) is White_Space in Unicode but not in JS.
		assert_eq!(trim("\u{85}a"), "\u{85}a");
		assert_eq!(len16("a😀"), 3);
		assert_eq!(slice16("ab😀c", 3), "ab");
		assert_eq!(slice16("ab😀c", 4), "ab😀");
		assert_eq!(slice16("abc", 30), "abc");
	}

	#[test]
	fn utf16_cursor() {
		let text = "é😀a";
		let mut cursor = Utf16Cursor::new(text);
		assert_eq!(cursor.at(0), 0);
		assert_eq!(cursor.at(2), 1);
		assert_eq!(cursor.at(6), 3);
		assert_eq!(cursor.at(7), 4);
	}

	#[test]
	fn rounds_like_math_round() {
		assert_eq!(round(2.5), 3.0);
		assert_eq!(round(-2.5), -2.0);
		assert_eq!(round(-12.5), -12.0);
		assert_eq!(round(0.49), 0.0);
	}

	#[test]
	fn numbers_parse_like_number() {
		assert_eq!(number(""), Some(0.0));
		assert_eq!(number("128"), Some(128.0));
		assert_eq!(number("1e2"), Some(100.0));
		assert_eq!(number(".5"), Some(0.5));
		assert_eq!(number("0x10"), Some(16.0));
		assert_eq!(number("-Infinity"), Some(f64::NEG_INFINITY));
		assert_eq!(number("inf"), None);
		assert_eq!(number("NaN"), None);
		assert_eq!(number("12px"), None);
		assert_eq!(number("-0x10"), None);
	}

	#[test]
	fn numbers_print_like_js() {
		for (x, want) in [
			(128.0, "128"),
			(0.5, "0.5"),
			(-3.25, "-3.25"),
			(1e21, "1e+21"),
			(1.5e21, "1.5e+21"),
			(1e20, "100000000000000000000"),
			(1e-7, "1e-7"),
			(0.000001, "0.000001"),
			(123.456, "123.456"),
			(0.1 + 0.2, "0.30000000000000004"),
			(f64::INFINITY, "Infinity"),
		] {
			assert_eq!(number_to_string(x), want, "{x}");
		}
		assert_eq!(locale_integer(1234567), "1,234,567");
		assert_eq!(locale_integer(999), "999");
	}
}
