//! `@reloop/db/html-to-text` (`htmlToText`): the text/plain alternative for
//! HTML-only sends. Shared by the mail API (step 5) and SMTP submissions
//! (log-incoming) so both paths produce the same text/plain part.
//!
//! Uses the same `html-to-text` converter and selectors as React Email's
//! `render(…, { plainText: true })`, so API sends and template sends produce
//! identical text:
//!
//! ```ts
//! const PLAIN_TEXT_SELECTORS: SelectorDefinition[] = [
//!     { selector: "img", format: "skip" },
//!     { selector: "[data-skip-in-text=true]", format: "skip" },
//!     { selector: "a", options: { linkBrackets: false } },
//! ];
//!
//! export function htmlToText(html: string): string {
//!     return convert(html, { selectors: PLAIN_TEXT_SELECTORS }).trim();
//! }
//! ```
//!
//! The converter (htmlparser2 8 + html-to-text 9) is copied from the tools
//! service's port (`deliverability_test/html`), with the three selectors
//! added.

mod entities;
mod js;
mod parser;
mod to_text;

pub use to_text::{MAX_DEPTH, TooDeep};

/// `htmlToText(html)`. Fails only where the JS converter overflowed its
/// stack (more than [`MAX_DEPTH`] nested elements), which threw in TS.
pub fn html_to_text(html: &str) -> Result<String, TooDeep> {
	Ok(js::trim(&to_text::convert(html)?).to_string())
}

#[cfg(test)]
mod tests {
	use super::html_to_text;

	fn text(html: &str) -> String {
		html_to_text(html).unwrap()
	}

	/// `test/html-to-text.test.ts`: keeps paragraph and line breaks.
	#[test]
	fn keeps_paragraph_and_line_breaks() {
		assert_eq!(
			text("<p>Hi Vishnu,</p><p>Thanks<br>for reaching out</p>"),
			"Hi Vishnu,\n\nThanks\nfor reaching out"
		);
	}

	/// `test/html-to-text.test.ts`: drops head, style, script and comments.
	#[test]
	fn drops_head_style_script_and_comments() {
		let html = "<html><head><title>T</title><style>p{color:red}</style></head><body><!-- x --><script>alert(1)</script><p>Body</p></body></html>";
		assert_eq!(text(html), "Body");
	}

	/// `test/html-to-text.test.ts`: matches React Email plain-text output
	/// for links and images.
	#[test]
	fn matches_react_email_plain_text_for_links_and_images() {
		assert_eq!(
			text(r#"<a href="https://reloop.sh/docs">Read the docs</a>"#),
			"Read the docs https://reloop.sh/docs"
		);
		assert_eq!(
			text(r#"<p>Logo <img src="x.png" alt="Logo"> &copy; 2026</p>"#),
			"Logo © 2026"
		);
		assert_eq!(
			text(r#"<p>Hi</p><div data-skip-in-text="true">Preview</div>"#),
			"Hi"
		);
	}

	#[test]
	fn skip_selector_wins_over_tag_formats_and_needs_the_exact_value() {
		assert_eq!(
			text(r#"<p>Hi</p><a href="https://x.example" data-skip-in-text="true">x</a>"#),
			"Hi"
		);
		assert_eq!(
			text(r#"<p>Hi</p><div data-skip-in-text="false">Shown</div>"#),
			"Hi\n\nShown"
		);
	}

	/// Outputs of the TS `htmlToText` (html-to-text 9.0.5) for these inputs.
	#[test]
	fn matches_ts_on_edge_cases() {
		for (html, want) in [
			(
				r#"<a href="https://x.co/?a=1&amp;amp;b=2">Go</a>"#,
				"Go https://x.co/?a=1&amp;b=2",
			),
			(
				"<table><tr><td>A</td><td>B</td></tr></table><h2>Title</h2><ul><li>x</li></ul>",
				"AB\n\n\nTITLE\n\n * x",
			),
			(
				r#"<p>see <a href="https://x.co">https://x.co</a></p>"#,
				"see https://x.co https://x.co",
			),
			(r#"<div data-skip-in-text="TRUE">X</div><p>y</p>"#, "X\n\ny"),
			(r##"<a href="#x">anchor</a> <img alt="A">"##, "anchor"),
			(
				"<blockquote>quoted <b>bold</b></blockquote>",
				"> quoted bold",
			),
		] {
			assert_eq!(text(html), want, "{html}");
		}
	}

	#[test]
	fn link_without_text_is_the_bare_href_and_hash_links_are_text() {
		assert_eq!(text(r#"<a href="mailto:a@b.co"></a>"#), "a@b.co");
		assert_eq!(text(r##"<a href="#top">Top</a>"##), "Top");
	}
}
