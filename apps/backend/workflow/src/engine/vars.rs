//! Text helpers shared by the step runners: `{{var}}` interpolation
//! (`resolve-email.ts`) and `{{{var}}}` filling (`@reloop/db/template-vars`).
//! JS `String(value)` is [`crate::js::string`].

use std::{collections::HashMap, sync::LazyLock};

use regex::{NoExpand, Regex};

/// `{{ key }}` with `key` of `[A-Za-z0-9_.]` (JS `[\w.]+`).
static DOUBLE_BRACE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"\{\{\s*([A-Za-z0-9_.]+)\s*\}\}").expect("valid regex"));

/// `interpolate` from `resolve-email.ts`: unknown keys become empty.
pub fn interpolate(template: &str, vars: &HashMap<&str, String>) -> String {
	DOUBLE_BRACE
		.replace_all(template, |caps: &regex::Captures<'_>| {
			vars.get(&caps[1]).cloned().unwrap_or_default()
		})
		.into_owned()
}

/// `escapeHtml` from `@reloop/db/template-vars` (`& < > " '`).
pub fn escape_html_attr(value: &str) -> String {
	let mut out = String::with_capacity(value.len());
	for c in value.chars() {
		match c {
			'&' => out.push_str("&amp;"),
			'<' => out.push_str("&lt;"),
			'>' => out.push_str("&gt;"),
			'"' => out.push_str("&quot;"),
			'\'' => out.push_str("&#39;"),
			c => out.push(c),
		}
	}
	out
}

/// `escapeHtml` from `send-email-step.ts` (`& < > "`, no `'`).
pub fn escape_html(value: &str) -> String {
	let mut out = String::with_capacity(value.len());
	for c in value.chars() {
		match c {
			'&' => out.push_str("&amp;"),
			'<' => out.push_str("&lt;"),
			'>' => out.push_str("&gt;"),
			'"' => out.push_str("&quot;"),
			c => out.push(c),
		}
	}
	out
}

/// `fillTripleBraceVars(input, vars, {html})`: each `{{{ name }}}` in turn,
/// in `vars` order, values HTML-escaped when `html`.
pub fn fill_triple_brace_vars(input: &str, vars: &[(String, String)], html: bool) -> String {
	let mut out = input.to_string();
	for (name, value) in vars {
		let Ok(pattern) = Regex::new(&format!(r"\{{\{{\{{\s*{}\s*\}}\}}\}}", regex::escape(name)))
		else {
			continue;
		};
		let replacement = if html {
			escape_html_attr(value)
		} else {
			value.clone()
		};
		out = pattern
			.replace_all(&out, NoExpand(&replacement))
			.into_owned();
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn interpolates_known_keys_and_blanks_the_rest() {
		let vars = HashMap::from([("contact.email", "a@b.c".to_string())]);
		assert_eq!(
			interpolate("To {{ contact.email }} {{missing}}!", &vars),
			"To a@b.c !"
		);
		// Triple braces keep the outer pair, like the JS regex.
		assert_eq!(interpolate("{{{contact.email}}}", &vars), "{a@b.c}");
	}

	#[test]
	fn fills_triple_braces_escaped_and_literal() {
		let vars = vec![
			("name".to_string(), "<b>$1 & 'x'</b>".to_string()),
			("a.b".to_string(), "dot".to_string()),
		];
		assert_eq!(
			fill_triple_brace_vars("Hi {{{ name }}}, {{{a.b}}} {{{aXb}}}", &vars, true),
			"Hi &lt;b&gt;$1 &amp; &#39;x&#39;&lt;/b&gt;, dot {{{aXb}}}"
		);
		assert_eq!(
			fill_triple_brace_vars("{{{name}}}", &vars, false),
			"<b>$1 & 'x'</b>"
		);
	}
}
