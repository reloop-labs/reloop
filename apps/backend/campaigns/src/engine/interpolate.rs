//! Merge tags (`lib/campaign/interpolate.ts`, `escapeHtml` from
//! `@reloop/db/template-vars`).
//!
//! `{{key}}`, `{{{key}}}` and `{{key | default: "fallback"}}`. In an HTML
//! body every value (and fallback) is HTML-escaped: contact fields are
//! user-supplied. JS `\w` is ASCII-only, hence `[A-Za-z0-9_.]` here. The
//! `regex` crate runs in linear time, so a hostile template cannot ReDoS.

use std::{collections::HashMap, sync::LazyLock};

use regex::{Captures, Regex};
use serde_json::Value;

static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r#"\{\{\{\s*([A-Za-z0-9_.]+)\s*\}\}\}|\{\{\s*([A-Za-z0-9_.]+)(?:\s*\|\s*default:\s*["']([^"']*)["'])?\s*\}\}"#,
	)
	.expect("valid regex")
});

pub type Vars = HashMap<String, String>;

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

/// `interpolate`. An empty value falls back like a missing one.
pub fn interpolate(template: &str, vars: &Vars, html: bool) -> String {
	PLACEHOLDER
		.replace_all(template, |caps: &Captures| {
			let key = caps
				.get(1)
				.or_else(|| caps.get(2))
				.map_or("", |m| m.as_str());
			let value = vars
				.get(key)
				.map(String::as_str)
				.filter(|v| !v.is_empty())
				.unwrap_or_else(|| caps.get(3).map_or("", |m| m.as_str()));
			if html {
				escape_html(value)
			} else {
				value.to_string()
			}
		})
		.into_owned()
}

/// `campaignMergeVars`. (Contacts have no `properties` column, so the TS
/// properties branch never ran; it is not ported.)
pub fn merge_vars(
	email: &str,
	first_name: Option<&str>,
	last_name: Option<&str>,
	unsubscribe_url: Option<&str>,
) -> Vars {
	let first = first_name.unwrap_or_default();
	let last = last_name.unwrap_or_default();
	let unsubscribe = unsubscribe_url.unwrap_or_default();
	[
		("email", email),
		("firstName", first),
		("lastName", last),
		("contact.email", email),
		("contact.firstName", first),
		("contact.lastName", last),
		("EMAIL", email),
		("FIRST_NAME", first),
		("LAST_NAME", last),
		("unsubscribe_url", unsubscribe),
		("UNSUBSCRIBE_URL", unsubscribe),
	]
	.into_iter()
	.map(|(k, v)| (k.to_string(), v.to_string()))
	.collect()
}

/// Caller-supplied test-send variables, stringified the way JS `String()`
/// would. `null` counts as missing (the placeholder's fallback applies).
pub fn extend_with_json(vars: &mut Vars, extra: &serde_json::Map<String, Value>) {
	for (key, value) in extra {
		let text = match value {
			Value::Null => {
				vars.remove(key);
				continue;
			}
			Value::String(s) => s.clone(),
			Value::Bool(b) => b.to_string(),
			Value::Number(n) => n.to_string(),
			Value::Array(items) => items
				.iter()
				.map(|item| match item {
					Value::String(s) => s.clone(),
					Value::Null => String::new(),
					other => other.to_string(),
				})
				.collect::<Vec<_>>()
				.join(","),
			Value::Object(_) => "[object Object]".to_string(),
		};
		vars.insert(key.clone(), text);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn vars(pairs: &[(&str, &str)]) -> Vars {
		pairs
			.iter()
			.map(|(k, v)| (k.to_string(), v.to_string()))
			.collect()
	}

	#[test]
	fn replaces_simple_and_defaulted_placeholders() {
		let v = vars(&[("firstName", "Ada"), ("lastName", "")]);
		assert_eq!(
			interpolate(
				"Hi {{firstName}} {{ lastName | default: \"Friend\" }} {{{firstName}}} {{missing}}!",
				&v,
				false
			),
			"Hi Ada Friend Ada !"
		);
		assert_eq!(interpolate("{{x|default:'y'}}", &Vars::new(), false), "y");
		assert_eq!(
			interpolate(
				"{{contact.email}}",
				&vars(&[("contact.email", "a@b")]),
				false
			),
			"a@b"
		);
	}

	#[test]
	fn escapes_contact_values_in_html_bodies_only() {
		let v = vars(&[("firstName", "<a href=\"x\">'&")]);
		assert_eq!(
			interpolate("<p>{{firstName}}</p>", &v, true),
			"<p>&lt;a href=&quot;x&quot;&gt;&#39;&amp;</p>"
		);
		assert_eq!(interpolate("{{firstName}}", &v, false), "<a href=\"x\">'&");
	}

	#[test]
	fn escapes_defaulted_fallbacks_in_html_bodies() {
		assert_eq!(
			interpolate("{{x | default: \"<b>\"}}", &Vars::new(), true),
			"&lt;b&gt;"
		);
	}

	#[test]
	fn values_with_dollar_signs_stay_literal() {
		let v = vars(&[("x", "$1 $& $$")]);
		assert_eq!(interpolate("{{x}}", &v, false), "$1 $& $$");
	}

	#[test]
	fn merge_vars_expose_unsubscribe_aliases() {
		let v = merge_vars("a@b.c", Some("Ada"), None, Some("https://u"));
		assert_eq!(v["unsubscribe_url"], "https://u");
		assert_eq!(v["UNSUBSCRIBE_URL"], "https://u");
		assert_eq!(v["FIRST_NAME"], "Ada");
		assert_eq!(v["lastName"], "");
		let v = merge_vars("a@b.c", None, None, None);
		assert_eq!(v["unsubscribe_url"], "");
	}

	#[test]
	fn json_variables_stringify_like_js() {
		let mut v = merge_vars("a@b.c", Some("there"), None, None);
		let extra =
			serde_json::json!({"firstName": "Bob", "n": 3, "o": {}, "z": null, "l": [1, "a"]});
		extend_with_json(&mut v, extra.as_object().unwrap());
		assert_eq!(v["firstName"], "Bob");
		assert_eq!(v["n"], "3");
		assert_eq!(v["o"], "[object Object]");
		assert_eq!(v["l"], "1,a");
		assert!(!v.contains_key("z"));
	}
}
