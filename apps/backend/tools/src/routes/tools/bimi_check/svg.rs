//! SVG Tiny PS heuristics for BIMI logos (`lib/svg-tiny-ps.ts`). Not a full
//! SVG parser: it flags only what stops a logo from showing. Every pattern
//! runs on the `regex` crate (linear time) over at most 256 KB.

use std::sync::LazyLock;

use regex::Regex;

use super::parse::CheckStatus;
use crate::routes::tools::spam_check::js::{self, WS_CLASS};

#[derive(Debug, Clone, PartialEq)]
pub struct SvgIssue {
	pub status: CheckStatus,
	pub code: &'static str,
	pub detail: String,
	pub fix: Option<&'static str>,
}

pub struct SvgResult {
	pub ok: bool,
	pub issues: Vec<SvgIssue>,
}

/// A JS `/i` pattern (ASCII case folding) where `\s` is JS whitespace.
fn js_pattern(pattern: &str) -> Regex {
	let pattern = pattern.replace(r"\s", &format!("(?u:[{WS_CLASS}])"));
	Regex::new(&format!("(?i-u){pattern}")).expect("valid SVG pattern")
}

struct Disallowed {
	pattern: Regex,
	code: &'static str,
	detail: &'static str,
}

static DISALLOWED: LazyLock<Vec<Disallowed>> = LazyLock::new(|| {
	let rule = |pattern: &str, code, detail| Disallowed {
		pattern: js_pattern(pattern),
		code,
		detail,
	};
	vec![
		rule(
			r"<script(?:\s|>)",
			"script",
			"SVG contains a <script> element.",
		),
		rule(
			r"<foreignObject(?:\s|>)",
			"foreignObject",
			"SVG contains <foreignObject>, which BIMI Tiny PS forbids.",
		),
		rule(
			r"\bon[a-z]+\s*=",
			"event-handler",
			"SVG contains an event handler attribute.",
		),
		rule(
			"javascript:",
			"javascript-url",
			"SVG contains a javascript: URL.",
		),
		rule(
			r"<(?:animate|animateTransform|animateMotion|set)(?:\s|>)",
			"animation",
			"SVG contains SMIL animation, which Tiny PS does not allow.",
		),
	]
});

static SVG_TAG: LazyLock<Regex> = LazyLock::new(|| js_pattern(r"<svg(?:\s|>)"));
/// `/(?:xlink:)?href\s*=\s*["']([^"']*)["']/gi`.
static HREF: LazyLock<Regex> =
	LazyLock::new(|| js_pattern(r#"(?:xlink:)?href\s*=\s*["'](?u:([^"']*))["']"#));
/// `extractAttr(svg, "viewBox")`.
static VIEW_BOX: LazyLock<Regex> =
	LazyLock::new(|| js_pattern(r#"\bviewBox\s*=\s*["'](?u:([^"']+))["']"#));

const STATIC_FIX: &str =
	"Export a static SVG Tiny PS logo with no scripts, animation, or external references.";

fn fail(code: &'static str, detail: impl Into<String>, fix: &'static str) -> SvgIssue {
	SvgIssue {
		status: CheckStatus::Fail,
		code,
		detail: detail.into(),
		fix: Some(fix),
	}
}

/// `inspectSvgTinyPs`.
pub fn inspect(svg: &str) -> SvgResult {
	let trimmed = js::trim(svg);
	let mut issues = Vec::new();

	if !SVG_TAG.is_match(trimmed) {
		issues.push(fail(
			"not-svg",
			"Fetched body is not an SVG document.",
			"Host an SVG Tiny PS logo at the l= URL, served as image/svg+xml.",
		));
		return SvgResult { ok: false, issues };
	}

	for rule in DISALLOWED.iter() {
		if rule.pattern.is_match(trimmed) {
			issues.push(fail(rule.code, rule.detail, STATIC_FIX));
		}
	}

	if HREF
		.captures_iter(trimmed)
		.any(|c| !js::trim(c.get(1).map_or("", |m| m.as_str())).starts_with('#'))
	{
		issues.push(fail(
			"external-ref",
			"SVG references an external resource.",
			"Embed all graphics inline. BIMI logos may not load remote assets.",
		));
	}

	if let Some(view_box) = VIEW_BOX.captures(trimmed).and_then(|c| c.get(1)) {
		let parts = split_view_box(view_box.as_str());
		if let (Some(Some(width)), Some(Some(height))) = (parts.get(2), parts.get(3))
			&& *width > 0.0
			&& *height > 0.0
			&& width != height
		{
			issues.push(SvgIssue {
				status: CheckStatus::Warn,
				code: "not-square",
				detail: format!(
					"viewBox is {}×{}; BIMI logos should be square.",
					js::number_to_string(*width),
					js::number_to_string(*height)
				),
				fix: Some("Use a square viewBox (for example 0 0 128 128)."),
			});
		}
	}

	let ok = issues.iter().all(|i| i.status != CheckStatus::Fail);
	if ok && issues.is_empty() {
		issues.push(SvgIssue {
			status: CheckStatus::Pass,
			code: "tiny-ps",
			detail: "SVG is square with no scripts, animation, or external references.".into(),
			fix: None,
		});
	}
	SvgResult { ok, issues }
}

/// `viewBox.trim().split(/[\s,]+/).map(Number)`: `None` is `NaN`.
fn split_view_box(view_box: &str) -> Vec<Option<f64>> {
	let trimmed = js::trim(view_box);
	let mut parts = Vec::new();
	let mut current = String::new();
	let mut in_separator = false;
	for c in trimmed.chars() {
		if c == ',' || js::is_ws(c) {
			if !in_separator {
				parts.push(std::mem::take(&mut current));
			}
			in_separator = true;
		} else {
			in_separator = false;
			current.push(c);
		}
	}
	parts.push(current);
	parts.iter().map(|p| js::number(p)).collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn codes(svg: &str) -> Vec<&'static str> {
		inspect(svg).issues.iter().map(|i| i.code).collect()
	}

	#[test]
	fn flags_what_stops_a_logo() {
		assert_eq!(codes("<html></html>"), ["not-svg"]);
		assert_eq!(
			codes(r#"<svg viewBox="0 0 10 10"><path d="M0"/></svg>"#),
			["tiny-ps"]
		);
		assert_eq!(codes("<SVG><SCRIPT>x</SCRIPT></SVG>"), ["script"]);
		assert_eq!(
			codes(
				r#"<svg onload = "x()"><foreignObject></foreignObject><a href="javascript:x"/><animate></animate></svg>"#
			),
			[
				"foreignObject",
				"event-handler",
				"javascript-url",
				"animation",
				"external-ref"
			]
		);
		assert_eq!(
			codes(r##"<svg><use xlink:href="#a"/><use href=" #b "/></svg>"##),
			["tiny-ps"]
		);
		assert_eq!(
			codes(r#"<svg><image href="https://x.com/a.png"/></svg>"#),
			["external-ref"]
		);
	}

	#[test]
	fn square_check_uses_js_numbers() {
		let result = inspect(r#"<svg viewBox="0,0 , 128.5  64"></svg>"#);
		assert!(result.ok);
		assert_eq!(
			result.issues[0].detail,
			"viewBox is 128.5×64; BIMI logos should be square."
		);
		assert_eq!(codes(r#"<svg viewBox="0 0 1e2 100"></svg>"#), ["tiny-ps"]);
		assert_eq!(codes(r#"<svg viewBox="0 0 abc 100"></svg>"#), ["tiny-ps"]);
		assert_eq!(
			split_view_box(" 0 0 10 "),
			[Some(0.0), Some(0.0), Some(10.0)]
		);
	}

	#[test]
	fn hostile_input_is_linear() {
		let svg = format!("<svg {}", "on".repeat(100_000) + &" ".repeat(100_000));
		let started = std::time::Instant::now();
		inspect(&svg);
		assert!(started.elapsed() < std::time::Duration::from_secs(2));
	}
}
