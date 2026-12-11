//! The request fingerprint, byte for byte what the TS plugin computes:
//! `sha256("POST <path>\n" + stableStringify(body))`.
//!
//! `stableStringify` is `JSON.stringify` with object keys sorted, so the
//! output has to follow JavaScript, not serde_json: numbers are IEEE doubles
//! printed by `Number.prototype.toString` (`1.0` → `1`, `1e21` → `1e+21`,
//! integers past 2^53 rounded), strings escape only `"`, `\` and control
//! characters, and keys sort by UTF-16 code units.

use std::fmt::Write;

use serde_json::Value;

use crate::auth::keys::sha256_hex;

/// `sha256("POST {path}\n{stableStringify(body)}")`; `None` body is JSON `null`.
pub fn fingerprint(path: &str, body: Option<&Value>) -> String {
	let mut text = format!("POST {path}\n");
	stable_stringify(body.unwrap_or(&Value::Null), &mut text);
	sha256_hex(&text)
}

/// Appends `stableStringify(value)` to `out`.
pub fn stable_stringify(value: &Value, out: &mut String) {
	match value {
		Value::Null => out.push_str("null"),
		Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
		Value::Number(n) => js_number(n.as_f64().unwrap_or(f64::NAN), out),
		Value::String(s) => js_string(s, out),
		Value::Array(items) => {
			out.push('[');
			for (i, item) in items.iter().enumerate() {
				if i > 0 {
					out.push(',');
				}
				stable_stringify(item, out);
			}
			out.push(']');
		}
		Value::Object(map) => {
			let mut keys: Vec<&String> = map.keys().collect();
			// `Array.prototype.sort` compares UTF-16 code units.
			keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
			out.push('{');
			for (i, key) in keys.into_iter().enumerate() {
				if i > 0 {
					out.push(',');
				}
				js_string(key, out);
				out.push(':');
				stable_stringify(&map[key], out);
			}
			out.push('}');
		}
	}
}

/// `JSON.stringify` of a string.
fn js_string(s: &str, out: &mut String) {
	out.push('"');
	for c in s.chars() {
		match c {
			'"' => out.push_str("\\\""),
			'\\' => out.push_str("\\\\"),
			'\u{8}' => out.push_str("\\b"),
			'\u{c}' => out.push_str("\\f"),
			'\n' => out.push_str("\\n"),
			'\r' => out.push_str("\\r"),
			'\t' => out.push_str("\\t"),
			c if (c as u32) < 0x20 => {
				let _ = write!(out, "\\u{:04x}", c as u32);
			}
			c => out.push(c),
		}
	}
	out.push('"');
}

/// `Number.prototype.toString()` for a finite double (ECMA-262
/// Number::toString), built on Rust's shortest round-trip digits.
fn js_number(x: f64, out: &mut String) {
	if !x.is_finite() {
		// JSON.stringify turns NaN and Infinity into null; JSON input
		// cannot produce them, but stay faithful.
		out.push_str("null");
		return;
	}
	if x == 0.0 {
		out.push('0');
		return;
	}
	if x < 0.0 {
		out.push('-');
	}
	// `{:e}` gives the shortest digits that round-trip: "1.2345e3".
	let scientific = format!("{:e}", x.abs());
	let (mantissa, exponent) = scientific
		.split_once('e')
		.unwrap_or((scientific.as_str(), "0"));
	let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
	let k = digits.len() as i32;
	// n: position of the decimal point relative to the digits.
	let n = exponent.parse::<i32>().unwrap_or(0) + 1;
	if k <= n && n <= 21 {
		out.push_str(&digits);
		out.extend(std::iter::repeat_n('0', (n - k) as usize));
	} else if 0 < n && n <= 21 {
		out.push_str(&digits[..n as usize]);
		out.push('.');
		out.push_str(&digits[n as usize..]);
	} else if -6 < n && n <= 0 {
		out.push_str("0.");
		out.extend(std::iter::repeat_n('0', (-n) as usize));
		out.push_str(&digits);
	} else {
		out.push_str(&digits[..1]);
		if k > 1 {
			out.push('.');
			out.push_str(&digits[1..]);
		}
		let e = n - 1;
		let _ = write!(out, "e{}{}", if e >= 0 { '+' } else { '-' }, e.abs());
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn stable(json: &str) -> String {
		let value: Value = serde_json::from_str(json).unwrap();
		let mut out = String::new();
		stable_stringify(&value, &mut out);
		out
	}

	/// Inputs and outputs of the TS `stableStringify(JSON.parse(input))`.
	#[test]
	fn matches_javascript_output() {
		for (input, expected) in [
			(r#"{"name":"a"}"#, r#"{"name":"a"}"#),
			(
				r#"{"b":1,"a":[1.0,2.5,-0,1e21,1e-7,123456789012345678901234,0.000001,9007199254740993],"c":{"z":null,"y":true,"x":"q\"\n\u0001\u001f/ é😀"}}"#,
				"{\"a\":[1,2.5,0,1e+21,1e-7,1.2345678901234569e+23,0.000001,9007199254740992],\"b\":1,\"c\":{\"x\":\"q\\\"\\n\\u0001\\u001f/\u{2028}é😀\",\"y\":true,\"z\":null}}",
			),
			(
				r#"{"ä":1,"z":2,"A":3,"😀":4,"Ａ":5,"10":6,"9":7}"#,
				r#"{"10":6,"9":7,"A":3,"z":2,"ä":1,"😀":4,"Ａ":5}"#,
			),
			(r#"[1,"x",{"k":[]}]"#, r#"[1,"x",{"k":[]}]"#),
			(r#""str""#, r#""str""#),
			("12.50", "12.5"),
			(
				r#"{"n":1e300,"m":-1.5e-10,"o":100,"p":0.1,"q":1e20,"r":123e-20}"#,
				r#"{"m":-1.5e-10,"n":1e+300,"o":100,"p":0.1,"q":100000000000000000000,"r":1.23e-18}"#,
			),
		] {
			assert_eq!(stable(input), expected, "{input}");
		}
	}

	#[test]
	fn fingerprints_match_typescript() {
		let body: Value = serde_json::from_str(r#"{"name":"a"}"#).unwrap();
		assert_eq!(
			fingerprint("/api/test/things", Some(&body)),
			"9711b0815fe926407d2af74385126722fb688f28dc8ab1c92504b946c628ce93"
		);
		assert_eq!(
			fingerprint("/api/test/things", None),
			"6fcd1531394183ac7630156d71736f00e61f85d1dac9e550a7a218b9ac113c62"
		);
	}

	#[test]
	fn number_edge_cases() {
		for (x, expected) in [
			(1.0, "1"),
			(-1.5, "-1.5"),
			(0.1 + 0.2, "0.30000000000000004"),
			(123456.0, "123456"),
			(1e-6, "0.000001"),
			(1.5e-6, "0.0000015"),
			(1e-7, "1e-7"),
			(1e21, "1e+21"),
			(999999999999999900000.0, "999999999999999900000"),
			(f64::MAX, "1.7976931348623157e+308"),
			(5e-324, "5e-324"),
		] {
			let mut out = String::new();
			js_number(x, &mut out);
			assert_eq!(out, expected, "{x}");
		}
	}
}
