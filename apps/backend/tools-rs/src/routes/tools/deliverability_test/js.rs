//! The JavaScript number and string semantics the TS analyzers rely on:
//! `Number#toFixed`, `parseFloat` and Latin-1 ("binary") strings. String
//! helpers shared with other tools live in `spam_check::js`.

pub use super::super::spam_check::js::{WS_CLASS, is_ws, len16, number_to_string, slice16, trim};

/// `Number#toFixed(digits)`: rounds the exact binary value, ties away from
/// zero (`(1.25).toFixed(1)` is `"1.3"`, where Rust's `{:.1}` gives `"1.2"`).
pub fn to_fixed(x: f64, digits: usize) -> String {
	if !x.is_finite() || x.abs() >= 1e21 {
		return number_to_string(x);
	}
	// Every finite double has a terminating expansion of at most 1074
	// fractional digits, so this is exact.
	let exact = format!("{:.1100}", x.abs());
	let (int_part, frac_part) = exact.split_once('.').unwrap_or((&exact, ""));
	let mut digits_out: Vec<u8> = int_part
		.bytes()
		.chain(frac_part.bytes().take(digits))
		.collect();
	if frac_part.as_bytes().get(digits).is_some_and(|d| *d >= b'5') {
		let mut index = digits_out.len();
		loop {
			if index == 0 {
				digits_out.insert(0, b'1');
				break;
			}
			index -= 1;
			if digits_out[index] == b'9' {
				digits_out[index] = b'0';
			} else {
				digits_out[index] += 1;
				break;
			}
		}
	}
	let split = digits_out.len() - digits;
	let mut out = String::with_capacity(digits_out.len() + 2);
	if x < 0.0 {
		out.push('-');
	}
	out.push_str(std::str::from_utf8(&digits_out[..split]).unwrap_or("0"));
	if digits > 0 {
		out.push('.');
		out.push_str(std::str::from_utf8(&digits_out[split..]).unwrap_or(""));
	}
	out
}

/// `Number.parseFloat(String(x.toFixed(digits)))`.
pub fn round_fixed(x: f64, digits: usize) -> f64 {
	parse_float(&to_fixed(x, digits))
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
	fn to_fixed_rounds_like_javascript() {
		assert_eq!(to_fixed(1.25, 1), "1.3");
		assert_eq!(to_fixed(-1.25, 1), "-1.3");
		assert_eq!(to_fixed(1.05, 1), "1.1");
		assert_eq!(to_fixed(1.005, 2), "1.00");
		assert_eq!(to_fixed(0.0, 1), "0.0");
		assert_eq!(to_fixed(-0.04, 1), "-0.0");
		assert_eq!(to_fixed(9.95, 1), "9.9");
		assert_eq!(to_fixed(99.96, 1), "100.0");
		assert_eq!(to_fixed(7.25 * 0.6, 1), "4.3");
		assert_eq!(to_fixed(-1.2000000000000002, 1), "-1.2");
		assert_eq!(to_fixed(f64::INFINITY, 1), "Infinity");
		assert_eq!(to_fixed(0.15, 2), "0.15");
		assert_eq!(to_fixed(2.0 / 3.0, 2), "0.67");
	}

	#[test]
	fn parse_float_takes_the_numeric_prefix() {
		assert_eq!(parse_float("-1.2"), -1.2);
		assert_eq!(parse_float("  5.2 (spam)"), 5.2);
		assert_eq!(parse_float(".5"), 0.5);
		assert_eq!(parse_float("5."), 5.0);
		assert_eq!(parse_float("1e3x"), 1000.0);
		assert_eq!(parse_float("1e"), 1.0);
		assert_eq!(parse_float("-Infinity"), f64::NEG_INFINITY);
		assert!(parse_float("abc").is_nan());
		assert!(parse_float("").is_nan());
		assert!(parse_float(".").is_nan());
	}

	#[test]
	fn binary_strings_round_trip_bytes() {
		let raw = "Café".as_bytes();
		let s = latin1(raw);
		assert_eq!(s, "CafÃ©");
		assert_eq!(binary_to_utf8(&s), "Café");
	}
}
