//! JavaScript value semantics the TS service relied on implicitly: `Number(x)`
//! coercion, `String(x)` for the values a graph can hold, `trim()` and
//! UTF-16 lengths. Stored graphs and track properties are compared with
//! these, so a graph behaves the same whichever runtime runs it.

use serde_json::{Number, Value};

pub use reloop_service::scope::js_trim;

/// `Number(value)` for a JSON value; `None` is `undefined` (NaN).
pub fn number(value: Option<&Value>) -> f64 {
	match value {
		None => f64::NAN,
		Some(Value::Null) => 0.0,
		Some(Value::Bool(b)) => f64::from(u8::from(*b)),
		Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
		Some(Value::String(s)) => string_to_number(s),
		// `Number([])` is 0, `Number([x])` is `Number(String(x))`.
		Some(Value::Array(items)) => match items.as_slice() {
			[] => 0.0,
			[only] => match only {
				Value::Array(_) | Value::Object(_) => number(Some(only)),
				Value::Null => 0.0,
				other => string_to_number(&string(other)),
			},
			_ => f64::NAN,
		},
		Some(Value::Object(_)) => f64::NAN,
	}
}

/// `Number(text)`: trimmed, empty is 0, `Infinity`, `0x`/`0o`/`0b`
/// prefixes, otherwise a decimal literal or NaN.
pub fn string_to_number(text: &str) -> f64 {
	let s = js_trim(text);
	if s.is_empty() {
		return 0.0;
	}
	match s {
		"Infinity" | "+Infinity" => return f64::INFINITY,
		"-Infinity" => return f64::NEG_INFINITY,
		_ => {}
	}
	for (prefix, radix) in [
		("0x", 16),
		("0X", 16),
		("0o", 8),
		("0O", 8),
		("0b", 2),
		("0B", 2),
	] {
		if let Some(digits) = s.strip_prefix(prefix) {
			return if !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix)) {
				u128::from_str_radix(digits, radix).map_or(f64::INFINITY, |n| n as f64)
			} else {
				f64::NAN
			};
		}
	}
	// Rust also accepts "inf", "nan" and "infinity"; JavaScript doesn't.
	let decimal = s
		.chars()
		.all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'));
	if !decimal {
		return f64::NAN;
	}
	s.parse::<f64>().unwrap_or(f64::NAN)
}

/// A finite number as JSON the way `JSON.stringify` writes it (`5`, not
/// `5.0`); NaN and infinities become `null`, as in JavaScript.
pub fn number_value(n: f64) -> Value {
	if !n.is_finite() {
		return Value::Null;
	}
	if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
		// Integral and exact: `-0` prints as `0` in JavaScript too.
		return Value::Number(Number::from(n as i64));
	}
	Number::from_f64(n).map_or(Value::Null, Value::Number)
}

/// `String(n)` for a finite number in the ranges graphs use.
pub fn number_to_string(n: f64) -> String {
	if n.is_nan() {
		return "NaN".into();
	}
	if n.is_infinite() {
		return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
	}
	if n == 0.0 {
		// Both zeros print as "0".
		return "0".into();
	}
	if n.fract() == 0.0 && n.abs() < 1e21 {
		return format!("{n:.0}");
	}
	format!("{n}")
}

/// `String(value)` for JSON values.
pub fn string(value: &Value) -> String {
	match value {
		Value::Null => "null".into(),
		Value::Bool(b) => b.to_string(),
		Value::Number(n) => match (n.as_i64(), n.as_u64()) {
			(Some(i), _) => i.to_string(),
			(_, Some(u)) => u.to_string(),
			_ => number_to_string(n.as_f64().unwrap_or(f64::NAN)),
		},
		Value::String(s) => s.clone(),
		Value::Array(items) => items
			.iter()
			.map(|item| match item {
				Value::Null => String::new(),
				other => string(other),
			})
			.collect::<Vec<_>>()
			.join(","),
		Value::Object(_) => "[object Object]".into(),
	}
}

/// `String(value ?? "")`.
pub fn string_or_empty(value: Option<&Value>) -> String {
	match value {
		None | Some(Value::Null) => String::new(),
		Some(other) => string(other),
	}
}

/// `typeof value === "string" ? value.trim() : undefined`.
pub fn trimmed_str(value: Option<&Value>) -> Option<&str> {
	value.and_then(Value::as_str).map(js_trim)
}

/// Length in UTF-16 code units, as JavaScript (and TypeBox) count it.
pub fn length(text: &str) -> usize {
	text.encode_utf16().count()
}

/// `text.slice(0, max)` in UTF-16 units, never splitting a character (a
/// surrogate pair cut in half is dropped).
pub fn slice(text: &str, max: usize) -> &str {
	let mut units = 0;
	for (index, c) in text.char_indices() {
		units += c.len_utf16();
		if units > max {
			return &text[..index];
		}
	}
	text
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn number_coerces_like_javascript() {
		assert_eq!(number(Some(&json!("5"))), 5.0);
		assert_eq!(number(Some(&json!(" 1.5 "))), 1.5);
		assert_eq!(number(Some(&json!(""))), 0.0);
		assert_eq!(number(Some(&json!(null))), 0.0);
		assert_eq!(number(Some(&json!(true))), 1.0);
		assert_eq!(number(Some(&json!("0x10"))), 16.0);
		assert_eq!(number(Some(&json!([]))), 0.0);
		assert_eq!(number(Some(&json!(["7"]))), 7.0);
		assert_eq!(number(Some(&json!("1e3"))), 1000.0);
		assert_eq!(number(Some(&json!("Infinity"))), f64::INFINITY);
		for nan in [
			json!("inf"),
			json!("nan"),
			json!("abc"),
			json!({}),
			json!([1, 2]),
		] {
			assert!(number(Some(&nan)).is_nan(), "{nan}");
		}
		assert!(number(None).is_nan());
	}

	#[test]
	fn numbers_print_like_javascript() {
		assert_eq!(number_value(5.0).to_string(), "5");
		assert_eq!(number_value(1.5).to_string(), "1.5");
		assert_eq!(number_value(f64::NAN), Value::Null);
		assert_eq!(number_to_string(100.0), "100");
		assert_eq!(number_to_string(-0.0), "0");
		assert_eq!(number_to_string(-3.0), "-3");
		assert_eq!(string(&json!(100.0)), "100");
		assert_eq!(string(&json!([1, null, "a"])), "1,,a");
	}

	#[test]
	fn slice_counts_utf16_units() {
		assert_eq!(slice("abcdef", 3), "abc");
		assert_eq!(slice("a😀b", 2), "a");
		assert_eq!(slice("a😀b", 3), "a😀");
		assert_eq!(length("😀"), 2);
	}
}
