//! `@reloop/db/template-vars`: `{{{name}}}` placeholders, shared by the mail
//! API (step 5), campaigns and workflows so every send path fills template
//! variables the same way.
//!
//! Variable values come from API callers and from contact data, so they are
//! HTML-escaped when they land in an HTML body. Subjects, plain-text bodies
//! and recipients are not HTML, so they get the raw value.
//!
//! JS `\s` is spelled out ([`JS_SPACE`]) since Rust's `\s` differs on U+0085
//! and U+FEFF. Values are taken from a [`JsObject`], which iterates like
//! `Object.entries` (integer-like keys first), because the order decides
//! what a value inserted by an earlier variable becomes.

use regex::{NoExpand, Regex};
use serde_json::Value;

/// JS `\s` as a character class.
pub const JS_SPACE: &str = r"[\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";

/// `escapeHtml`: text or a quoted attribute.
pub fn escape_html(value: &str) -> String {
	let mut out = String::with_capacity(value.len());
	for ch in value.chars() {
		match ch {
			'&' => out.push_str("&amp;"),
			'<' => out.push_str("&lt;"),
			'>' => out.push_str("&gt;"),
			'"' => out.push_str("&quot;"),
			'\'' => out.push_str("&#39;"),
			_ => out.push(ch),
		}
	}
	out
}

/// `fillTripleBraceVars(input, vars, { html })`: replaces `{{{ name }}}` for
/// each variable, in [`JsObject`] order (a later variable also applies to
/// text an earlier one inserted, as in TS). With `html`, values are
/// HTML-escaped. Values are inserted literally (`$1` stays `$1`).
pub fn fill_triple_brace_vars(input: &str, vars: &JsObject, html: bool) -> String {
	let mut out = input.to_string();
	for (name, value) in vars.iter() {
		// Cheap pre-check: a placeholder holds the name verbatim.
		if !out.contains(name.as_str()) {
			continue;
		}
		let pattern = format!(
			r"\{{\{{\{{{JS_SPACE}*{}{JS_SPACE}*\}}\}}\}}",
			regex::escape(name)
		);
		let Ok(re) = Regex::new(&pattern) else {
			// Only a name too large for the regex size limit gets here; it
			// cannot appear in a template either.
			continue;
		};
		let replacement = if html {
			escape_html(value)
		} else {
			value.clone()
		};
		if let std::borrow::Cow::Owned(filled) = re.replace_all(&out, NoExpand(&replacement)) {
			out = filled;
		}
	}
	out
}

/// A plain JS object of strings (`Record<string, string>`): assignment keeps
/// a key's first position, and iteration lists integer-like keys first,
/// ascending, then the others in insertion order (`Object.entries`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct JsObject(Vec<(String, String)>);

impl JsObject {
	pub fn new() -> Self {
		Self::default()
	}

	/// `obj[key] = value`.
	pub fn set(&mut self, key: &str, value: String) {
		match self.0.iter_mut().find(|(k, _)| k == key) {
			Some(entry) => entry.1 = value,
			None => self.0.push((key.to_string(), value)),
		}
	}

	pub fn get(&self, key: &str) -> Option<&str> {
		self.0
			.iter()
			.find(|(k, _)| k == key)
			.map(|(_, v)| v.as_str())
	}

	pub fn is_empty(&self) -> bool {
		self.0.is_empty()
	}

	pub fn len(&self) -> usize {
		self.0.len()
	}

	/// `Object.entries(obj)` order.
	pub fn iter(&self) -> impl Iterator<Item = &(String, String)> {
		let mut indices: Vec<(u32, &(String, String))> = Vec::new();
		let mut others = Vec::new();
		for entry in &self.0 {
			match array_index(&entry.0) {
				Some(i) => indices.push((i, entry)),
				None => others.push(entry),
			}
		}
		indices.sort_by_key(|(i, _)| *i);
		indices.into_iter().map(|(_, e)| e).chain(others)
	}
}

impl<K: Into<String>, V: Into<String>> FromIterator<(K, V)> for JsObject {
	fn from_iter<T: IntoIterator<Item = (K, V)>>(iter: T) -> Self {
		let mut out = Self::default();
		for (k, v) in iter {
			out.set(&k.into(), v.into());
		}
		out
	}
}

/// A canonical array index (`"0"`, `"42"`, not `"01"`), below 2³² − 1.
fn array_index(key: &str) -> Option<u32> {
	if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
		return None;
	}
	if !key.bytes().all(|b| b.is_ascii_digit()) {
		return None;
	}
	key.parse::<u32>().ok().filter(|i| *i != u32::MAX)
}

/// JS `String(value)` for a JSON value (template variables may be numbers).
pub fn js_string(value: &Value) -> String {
	match value {
		Value::Null => "null".into(),
		Value::Bool(b) => b.to_string(),
		Value::Number(n) => js_number(n),
		Value::String(s) => s.clone(),
		// `Array.prototype.join`: null items are empty.
		Value::Array(items) => items
			.iter()
			.map(|item| match item {
				Value::Null => String::new(),
				other => js_string(other),
			})
			.collect::<Vec<_>>()
			.join(","),
		Value::Object(_) => "[object Object]".into(),
	}
}

/// `Number.prototype.toString()` for the values JSON can hold.
fn js_number(n: &serde_json::Number) -> String {
	if let Some(i) = n.as_i64() {
		return i.to_string();
	}
	if let Some(u) = n.as_u64() {
		return js_float(u as f64);
	}
	js_float(n.as_f64().unwrap_or(f64::NAN))
}

fn js_float(f: f64) -> String {
	if f.is_nan() {
		return "NaN".into();
	}
	if f == 0.0 {
		return "0".into();
	}
	let abs = f.abs();
	if (1e-7..1e21).contains(&abs) {
		if f.fract() == 0.0 && abs < 9.007_199_254_740_992e15 {
			return format!("{}", f as i64);
		}
		return format!("{f}");
	}
	// Exponent form: `1e+21`, `1.5e-8`.
	let formatted = format!("{f:e}");
	match formatted.split_once('e') {
		Some((mantissa, exponent)) if !exponent.starts_with('-') => {
			format!("{mantissa}e+{exponent}")
		}
		_ => formatted,
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn vars(entries: &[(&str, &str)]) -> JsObject {
		entries.iter().map(|(k, v)| (*k, *v)).collect()
	}

	#[test]
	fn fill_escapes_html_only_in_html() {
		let v = vars(&[("NAME", "<a href=\"x\">'&'</a>")]);
		assert_eq!(
			fill_triple_brace_vars("<p>{{{ NAME }}}</p>", &v, true),
			"<p>&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;</p>"
		);
		assert_eq!(
			fill_triple_brace_vars("Hi {{{NAME}}}", &v, false),
			"Hi <a href=\"x\">'&'</a>"
		);
	}

	#[test]
	fn fill_keeps_dollar_signs_and_regex_characters_literal() {
		let v = vars(&[("a.b", "$1 $& $$"), ("x", "y")]);
		assert_eq!(
			fill_triple_brace_vars("{{{a.b}}} {{{aXb}}} {{x}}", &v, false),
			"$1 $& $$ {{{aXb}}} {{x}}"
		);
	}

	#[test]
	fn fill_applies_variables_in_js_object_order() {
		let v = vars(&[("A", "{{{B}}}"), ("B", "b")]);
		assert_eq!(fill_triple_brace_vars("{{{A}}}", &v, false), "b");
		let v = vars(&[("A", "{{{1}}}"), ("1", "one")]);
		assert_eq!(fill_triple_brace_vars("{{{A}}}", &v, false), "{{{1}}}");
	}

	#[test]
	fn fill_allows_js_whitespace_inside_braces() {
		let v = vars(&[("X", "1")]);
		assert_eq!(fill_triple_brace_vars("{{{\u{A0}X\t}}}", &v, false), "1");
	}

	#[test]
	fn js_object_order() {
		let mut v = vars(&[("b", "1"), ("10", "x"), ("a", "2"), ("2", "y"), ("01", "z")]);
		v.set("b", "3".into());
		let keys: Vec<&str> = v.iter().map(|(k, _)| k.as_str()).collect();
		assert_eq!(keys, ["2", "10", "b", "a", "01"]);
		assert_eq!(v.get("b"), Some("3"));
	}

	#[test]
	fn js_string_matches_string_conversion() {
		assert_eq!(js_string(&json!("x")), "x");
		assert_eq!(js_string(&json!(42)), "42");
		assert_eq!(js_string(&json!(1.0)), "1");
		assert_eq!(js_string(&json!(1.5)), "1.5");
		assert_eq!(js_string(&json!(9007199254740991_i64)), "9007199254740991");
	}
}
