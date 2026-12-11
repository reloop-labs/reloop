//! Template variables: finding `{{{name}}}` placeholders in editor content
//! (`utils/extract-variables.ts`), syncing the stored variable list, and
//! filling placeholders for a test send (`fillTripleBraceVars` in
//! `packages/db/src/template-vars.ts`, shared with mail, campaigns and
//! workflow, so its escaping and replacement order are kept exactly).
//!
//! Regexes run on the `regex` crate (linear time, no ReDoS). JS `\s` is
//! spelled out ([`JS_SPACE`]) since Rust's `\s` differs on U+0085 and U+FEFF.

use std::{cmp::Ordering, collections::HashSet, sync::LazyLock};

use regex::{NoExpand, Regex};
use reloop_service::scope::js_trim;
use serde_json::{Map, Value};

/// JS `\s`: WhiteSpace and LineTerminator.
const JS_SPACE: &str = r"[\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";

static TRIPLE_BRACE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"\{\{\{([^{}]+)\}\}\}").unwrap());
static DOUBLE_BRACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{([^{}]+)\}\}").unwrap());
static WHOLE_TRIPLE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(&format!(
		r"^\{{\{{\{{{JS_SPACE}*([^{{}}]+?){JS_SPACE}*\}}\}}\}}$"
	))
	.unwrap()
});
static WHOLE_DOUBLE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(&format!(r"^\{{\{{{JS_SPACE}*([^{{}}]+?){JS_SPACE}*\}}\}}$")).unwrap()
});
/// `/<([^<>]+)>\s*$/`: the address in `"Name <a@b.c>"`.
static ANGLE_ADDRESS: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(&format!(r"<([^<>]+)>{JS_SPACE}*$")).unwrap());

/// `normalizeVariableName`: the bare name of `{{{name}}}`, `{{name}}` or a
/// stored key. Stray braces (legacy corruption) are removed.
pub fn normalize_variable_name(raw: &str) -> String {
	let trimmed = js_trim(raw);
	for whole in [&*WHOLE_TRIPLE, &*WHOLE_DOUBLE] {
		if let Some(caps) = whole.captures(trimmed) {
			return js_trim(&caps[1]).to_string();
		}
	}
	if trimmed.contains(['{', '}']) {
		return js_trim(&trimmed.replace(['{', '}'], "")).to_string();
	}
	trimmed.to_string()
}

/// Strings sorted like JS `Array.prototype.sort()`: by UTF-16 code units.
fn js_sort(items: &mut [String]) {
	items.sort_by(|a, b| cmp_utf16(a, b));
}

fn cmp_utf16(a: &str, b: &str) -> Ordering {
	a.encode_utf16().cmp(b.encode_utf16())
}

/// Placeholders found while walking content.
#[derive(Default)]
struct Found(HashSet<String>);

impl Found {
	fn add_name(&mut self, name: &str) {
		let normalized = normalize_variable_name(name);
		if !normalized.is_empty() {
			self.0.insert(format!("{{{{{{{normalized}}}}}}}"));
		}
	}

	fn add_from_text(&mut self, value: &str) {
		for caps in TRIPLE_BRACE.captures_iter(value) {
			self.add_name(&caps[1]);
		}
		for caps in DOUBLE_BRACE.captures_iter(value) {
			let whole = caps.get(0).expect("group 0 always matches");
			// Part of a triple-brace placeholder, already handled above.
			let bytes = value.as_bytes();
			if (whole.start() > 0 && bytes[whole.start() - 1] == b'{')
				|| bytes.get(whole.end()) == Some(&b'}')
			{
				continue;
			}
			self.add_name(&caps[1]);
		}
	}

	fn walk(&mut self, node: &Value) {
		// TS would throw on a non-object item; skipping it is the robust read.
		let Some(node) = node.as_object() else { return };
		let is_variable = node.get("type").and_then(Value::as_str) == Some("variable");
		if is_variable
			&& let Some(name) = node
				.get("attrs")
				.and_then(|a| a.get("name"))
				.and_then(Value::as_str)
			&& !js_trim(name).is_empty()
		{
			self.add_name(name);
		}
		if let Some(text) = node.get("text").and_then(Value::as_str) {
			self.add_from_text(text);
		}
		// `node.attrs ?? node.props`: string values of either (arrays too,
		// since `Object.entries` lists their items).
		let attrs = match node.get("attrs") {
			None | Some(Value::Null) => node.get("props"),
			attrs => attrs,
		};
		match attrs {
			Some(Value::Object(attrs)) => {
				for (key, value) in attrs {
					if is_variable && key == "name" {
						continue;
					}
					if let Value::String(text) = value {
						self.add_from_text(text);
					}
				}
			}
			Some(Value::Array(items)) => {
				for item in items {
					if let Value::String(text) = item {
						self.add_from_text(text);
					}
				}
			}
			_ => {}
		}
		for children in ["content", "children", "marks"] {
			if let Some(Value::Array(children)) = node.get(children) {
				for child in children {
					self.walk(child);
				}
			}
		}
	}
}

/// `extractVariablesFromContent`: unique `{{{name}}}` placeholders found in
/// TipTap / email-editor content, sorted. Recognizes `{{name}}` and
/// `{{{name}}}` in text and attribute strings, and TipTap `variable` nodes.
///
/// Recursion depth is bounded by serde_json's nesting limit (128), which
/// applies to request bodies and to `jsonb` read from Postgres alike.
pub fn extract_variables_from_content(content: &[Value]) -> Vec<String> {
	let mut found = Found::default();
	for block in content {
		found.walk(block);
	}
	let mut names: Vec<String> = found.0.into_iter().collect();
	js_sort(&mut names);
	names
}

/// A new variable entry: `{name, type: "string", defaultValue: null}`.
pub fn new_variable(name: &str) -> Value {
	serde_json::json!({ "name": name, "type": "string", "defaultValue": null })
}

/// `{...existing, name}`: the stored entry with its name rewritten (repairs
/// brace leftovers), keeping its other fields and key order.
fn renamed(existing: &Map<String, Value>, name: &str) -> Value {
	let mut entry = existing.clone();
	entry.insert("name".into(), Value::String(name.into()));
	Value::Object(entry)
}

/// The variable list for new content: one entry per placeholder in
/// `content`, keeping the type and default of an entry already in
/// `existing` with the same normalized name.
pub fn variables_for_content(content: &[Value], existing: Option<&Value>) -> Vec<Value> {
	let existing: Vec<(String, &Map<String, Value>)> = existing
		.and_then(Value::as_array)
		.into_iter()
		.flatten()
		.filter_map(|entry| {
			let entry = entry.as_object()?;
			let name = entry.get("name")?.as_str()?;
			Some((normalize_variable_name(name), entry))
		})
		.collect();
	extract_variables_from_content(content)
		.iter()
		.map(|raw| {
			let name = normalize_variable_name(raw);
			match existing.iter().find(|(n, _)| *n == name) {
				Some((_, entry)) => renamed(entry, &name),
				None => new_variable(&name),
			}
		})
		.collect()
}

/// An explicit variable list from a request, names normalized and
/// duplicates (after normalizing) and empty names dropped.
pub fn clean_variables(variables: Vec<Value>) -> Vec<Value> {
	let mut seen = HashSet::new();
	variables
		.into_iter()
		.filter_map(|variable| {
			let entry = variable.as_object()?;
			let name = normalize_variable_name(entry.get("name")?.as_str()?);
			if name.is_empty() || !seen.insert(name.clone()) {
				return None;
			}
			Some(renamed(entry, &name))
		})
		.collect()
}

/// `senderAddress`: `"Acme <team@acme.com>"` → `team@acme.com`; a bare
/// address passes through (trimmed).
pub fn sender_address(from: &str) -> &str {
	let inner = ANGLE_ADDRESS
		.captures(from)
		.and_then(|caps| caps.get(1))
		.map_or(from, |m| m.as_str());
	js_trim(inner)
}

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

/// `fillTripleBraceVars`: replaces `{{{ name }}}` for each variable, in
/// order (a later variable also applies to text an earlier one inserted, as
/// in TS). With `html`, values are HTML-escaped. Values are inserted
/// literally (`$1` stays `$1`).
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

/// A plain JS object of strings: assignment keeps a key's first position,
/// and iteration lists integer-like keys first, ascending, then the others
/// in insertion order (`Object.entries`).
#[derive(Debug, Default, Clone)]
pub struct JsObject(Vec<(String, String)>);

impl JsObject {
	pub fn set(&mut self, key: &str, value: String) {
		match self.0.iter_mut().find(|(k, _)| k == key) {
			Some(entry) => entry.1 = value,
			None => self.0.push((key.to_string(), value)),
		}
	}

	#[cfg(test)]
	pub fn get(&self, key: &str) -> Option<&str> {
		self.0
			.iter()
			.find(|(k, _)| k == key)
			.map(|(_, v)| v.as_str())
	}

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

/// JS `String(value)` for a JSON value.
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
		// Shortest round-trip digits; Rust prints integers without `.0` only
		// through the integer path.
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

	#[test]
	fn normalize_strips_braces() {
		assert_eq!(normalize_variable_name("{{{first_name}}}"), "first_name");
		assert_eq!(normalize_variable_name("{{first_name}}"), "first_name");
		assert_eq!(normalize_variable_name("{{{ first_name }}}"), "first_name");
		assert_eq!(normalize_variable_name("{first_name}"), "first_name");
		assert_eq!(normalize_variable_name("{ns_record}"), "ns_record");
		assert_eq!(normalize_variable_name("first_name"), "first_name");
		assert_eq!(
			normalize_variable_name("  first_name\u{FEFF}"),
			"first_name"
		);
		assert_eq!(normalize_variable_name("{{}}"), "");
	}

	fn paragraph(content: Value) -> Vec<Value> {
		vec![json!({ "type": "paragraph", "content": content })]
	}

	#[test]
	fn finds_tiptap_variable_nodes() {
		let content = paragraph(json!([
			{ "type": "text", "text": "Hello " },
			{ "type": "variable", "attrs": { "name": "first_name" } },
			{ "type": "text", "text": "!" },
		]));
		assert_eq!(
			extract_variables_from_content(&content),
			["{{{first_name}}}"]
		);
	}

	#[test]
	fn finds_triple_and_double_brace_placeholders() {
		let content = paragraph(json!([
			{ "type": "text", "text": "Hi {{{user.name}}} from {{{company}}}" },
		]));
		assert_eq!(
			extract_variables_from_content(&content),
			["{{{company}}}", "{{{user.name}}}"]
		);
		let content = paragraph(json!([
			{ "type": "text", "text": "Hi {{first_name}}, NS {{ns_record}}" },
		]));
		assert_eq!(
			extract_variables_from_content(&content),
			["{{{first_name}}}", "{{{ns_record}}}"]
		);
	}

	#[test]
	fn ignores_single_brace_text() {
		let content = paragraph(json!([
			{ "type": "text", "text": "Hi {first_name}, keep {literal}" },
		]));
		assert!(extract_variables_from_content(&content).is_empty());
	}

	#[test]
	fn dedupes_node_and_text() {
		let content = paragraph(json!([
			{ "type": "text", "text": "{{{email}}}" },
			{ "type": "variable", "attrs": { "name": "email" } },
		]));
		assert_eq!(extract_variables_from_content(&content), ["{{{email}}}"]);
	}

	#[test]
	fn reads_attrs_props_children_and_marks() {
		let content = vec![
			json!({ "type": "button", "attrs": { "href": "https://x.test/{{{link}}}" } }),
			json!({ "type": "block", "attrs": null, "props": { "title": "{{title}}" } }),
			json!({ "type": "list", "children": [{ "text": "{{{item}}}" }] }),
			json!({ "type": "text", "marks": [{ "type": "link", "attrs": { "href": "{{{mark}}}" } }] }),
			json!("not a node"),
			json!(null),
		];
		assert_eq!(
			extract_variables_from_content(&content),
			["{{{item}}}", "{{{link}}}", "{{{mark}}}", "{{{title}}}"]
		);
	}

	#[test]
	fn sorts_by_utf16_like_js() {
		// U+FF21 sorts after U+1F600's surrogates in UTF-16, before it in UTF-8.
		let content =
			paragraph(json!([{ "type": "text", "text": "{{{\u{FF21}}}} {{{\u{1F600}}}}" }]));
		assert_eq!(
			extract_variables_from_content(&content),
			["{{{\u{1F600}}}}", "{{{\u{FF21}}}}"]
		);
	}

	#[test]
	fn content_variables_keep_existing_settings() {
		let content = paragraph(json!([{ "type": "text", "text": "{{{a}}} {{b}}" }]));
		let existing = json!([
			{ "name": "{a}", "type": "number", "defaultValue": "1" },
			{ "name": "gone", "type": "string", "defaultValue": null },
		]);
		assert_eq!(
			variables_for_content(&content, Some(&existing)),
			vec![
				json!({ "name": "a", "type": "number", "defaultValue": "1" }),
				json!({ "name": "b", "type": "string", "defaultValue": null }),
			]
		);
	}

	#[test]
	fn explicit_variables_are_normalized_and_deduped() {
		let cleaned = clean_variables(vec![
			json!({ "name": "{{x}}", "type": "string", "defaultValue": null }),
			json!({ "name": "x", "type": "number", "defaultValue": "2" }),
			json!({ "name": "{}", "type": "string", "defaultValue": null }),
			json!({ "name": "y", "type": "number", "defaultValue": "3" }),
		]);
		assert_eq!(
			cleaned,
			vec![
				json!({ "name": "x", "type": "string", "defaultValue": null }),
				json!({ "name": "y", "type": "number", "defaultValue": "3" }),
			]
		);
	}

	#[test]
	fn sender_address_takes_the_angle_part() {
		assert_eq!(
			sender_address("Team <team@verified.com>"),
			"team@verified.com"
		);
		assert_eq!(sender_address("Team < team@x.test > "), "team@x.test");
		assert_eq!(sender_address(" bare@x.test "), "bare@x.test");
	}

	fn vars(pairs: &[(&str, &str)]) -> JsObject {
		let mut vars = JsObject::default();
		for (k, v) in pairs {
			vars.set(k, v.to_string());
		}
		vars
	}

	#[test]
	fn fill_escapes_html_bodies_only() {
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
		// A value inserted earlier is filled by a later variable, as in TS.
		let v = vars(&[("A", "{{{B}}}"), ("B", "b")]);
		assert_eq!(fill_triple_brace_vars("{{{A}}}", &v, false), "b");
		// Integer-like keys come first, so "1" runs before "A" here.
		let v = vars(&[("A", "{{{1}}}"), ("1", "one")]);
		assert_eq!(fill_triple_brace_vars("{{{A}}}", &v, false), "{{{1}}}");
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
		assert_eq!(js_string(&json!(0.1)), "0.1");
		assert_eq!(js_string(&json!(-2.5)), "-2.5");
		assert_eq!(js_string(&json!(1e21)), "1e+21");
		assert_eq!(js_string(&json!(1.5e-8)), "1.5e-8");
		assert_eq!(js_string(&json!(true)), "true");
		assert_eq!(js_string(&json!([1, null, "a", [2, 3]])), "1,,a,2,3");
		assert_eq!(js_string(&json!({ "a": 1 })), "[object Object]");
	}
}
