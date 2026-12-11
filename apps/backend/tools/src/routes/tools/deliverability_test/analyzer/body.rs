//! `check-body.ts`: MIME structure, text-to-HTML ratio, image alt text,
//! risky elements, List-Unsubscribe and the subject line.

use std::sync::LazyLock;

use regex::Regex;

use super::super::{
	js::{WS_CLASS, len16, number_to_string, round_fixed, trim},
	mime::ParsedEmail,
	report::{CategoryResult, CheckItem, CheckStatus},
};

static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").expect("valid regex"));
static IMG: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i-u:<img)[^>]+>").expect("valid regex"));
static ALT: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(&format!(
		r#"(?i-u:alt)[{WS_CLASS}]*=[{WS_CLASS}]*["'][^"']*["']"#
	))
	.expect("valid regex")
});
static SCRIPT: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i-u:<script)(?-u:\b)[^>]*>").expect("valid regex"));
static FORM: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i-u:<form)(?-u:\b)[^>]*>").expect("valid regex"));
static IFRAME: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i-u:<iframe)(?-u:\b)[^>]*>").expect("valid regex"));
static OBJECT: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"(?i-u:<object)(?-u:\b)|(?i-u:<embed)(?-u:\b)").expect("valid regex")
});

pub fn check_body(email: &ParsedEmail) -> CategoryResult {
	let mut items = Vec::new();
	let mut total: f64 = 0.0;
	let html = email.html.as_str();
	let has_html = !trim(html).is_empty();
	let has_text = !trim(&email.text).is_empty();

	if has_html && !has_text {
		total += -0.8;
		items.push(
			CheckItem::new(
				"body-html-only",
				"Missing plain text version (HTML only)",
				-0.8,
				CheckStatus::Warn,
				"The message contains an HTML body but lacks an accompanying text/plain multipart alternative.",
			)
			.details(vec![
				"Spam filters penalize HTML-only emails because legitimate newsletters almost always provide a text version.".into(),
			])
			.recommendations(vec![
				"Include a clean plain-text fallback in your multipart MIME message.".into(),
			]),
		);
	} else if has_html && has_text {
		items.push(CheckItem::new(
			"body-multipart",
			"Multipart MIME structure (HTML + Plain Text)",
			0.0,
			CheckStatus::Pass,
			"Message includes both HTML and plain text alternative versions.",
		));
	} else if has_text && !has_html {
		items.push(CheckItem::new(
			"body-plain-only",
			"Plain text format",
			0.0,
			CheckStatus::Pass,
			"Message is sent as clean plain text.",
		));
	}

	if has_html {
		let raw_length = len16(html);
		let text_length = len16(&email.text);
		let clean_length = if text_length > 0 {
			text_length
		} else {
			len16(trim(&TAG.replace_all(html, "")))
		};
		let ratio = if raw_length > 0 {
			round_fixed(clean_length as f64 / raw_length as f64, 2)
		} else {
			1.0
		};
		if raw_length > 2000 && ratio < 0.15 {
			total += -0.5;
			items.push(
				CheckItem::new(
					"body-low-ratio",
					format!(
						"Low text-to-code ratio ({}%)",
						number_to_string((ratio * 100.0 + 0.5).floor())
					),
					-0.5,
					CheckStatus::Warn,
					"The email has a large amount of HTML tags and formatting compared to actual text content.",
				)
				.recommendations(vec![
					"Simplify inline CSS styles and ensure your email contains sufficient readable copy.".into(),
				]),
			);
		}

		let images: Vec<&str> = IMG.find_iter(html).map(|m| m.as_str()).collect();
		let missing = images.iter().filter(|tag| !ALT.is_match(tag)).count();
		if !images.is_empty() {
			if missing > 0 {
				total += -0.4;
				items.push(
					CheckItem::new(
						"body-img-alt",
						format!("Images missing alt attributes ({missing}/{})", images.len()),
						-0.4,
						CheckStatus::Warn,
						format!(
							"{missing} out of {} images lack descriptive alt tags, hurting accessibility and spam scoring.",
							images.len()
						),
					)
					.recommendations(vec!["Add descriptive alt=\"...\" text to every <img> tag.".into()]),
				);
			} else {
				items.push(CheckItem::new(
					"body-img-clean",
					format!(
						"Image accessibility ({} images with alt tags)",
						images.len()
					),
					0.0,
					CheckStatus::Pass,
					"All embedded images include valid alt attributes.",
				));
			}
		}

		let mut risky = Vec::new();
		if SCRIPT.is_match(html) {
			risky.push("<script>");
		}
		if FORM.is_match(html) {
			risky.push("<form>");
		}
		if IFRAME.is_match(html) {
			risky.push("<iframe>");
		}
		if OBJECT.is_match(html) {
			risky.push("<object>/<embed>");
		}
		if !risky.is_empty() {
			let list = risky.join(", ");
			total += -2.0;
			items.push(
				CheckItem::new(
					"body-risky-html",
					format!("Dangerous HTML elements detected ({list})"),
					-2.0,
					CheckStatus::Fail,
					format!("Email contains forbidden or high-risk tags ({list}). Spam filters and webmail clients immediately quarantine these messages."),
				)
				.recommendations(vec![
					"Remove interactive forms, scripts, and embedded frames from your HTML template.".into(),
				]),
			);
		}
	}

	let unsubscribe = email.header("list-unsubscribe");
	let unsubscribe_post = email.header("list-unsubscribe-post");
	if !unsubscribe.is_empty() {
		let mut details = vec![format!("List-Unsubscribe: {unsubscribe}")];
		if !unsubscribe_post.is_empty() {
			details.push(format!("List-Unsubscribe-Post: {unsubscribe_post}"));
		}
		items.push(
			CheckItem::new(
				"body-unsubscribe",
				"List-Unsubscribe header present",
				0.0,
				CheckStatus::Pass,
				"Message includes RFC 8058 one-click List-Unsubscribe headers (required by Gmail & Yahoo for bulk senders).",
			)
			.details(details),
		);
	} else {
		items.push(
			CheckItem::new(
				"body-no-unsubscribe",
				"List-Unsubscribe header missing",
				0.0,
				CheckStatus::Info,
				"No List-Unsubscribe header found. If you send marketing or bulk newsletters, Google and Yahoo mandate this header.",
			)
			.recommendations(vec![
				"Add \"List-Unsubscribe: <https://your-domain.com/unsubscribe>, <mailto:unsubscribe@your-domain.com>\"".into(),
			]),
		);
	}

	let subject = email.subject.as_str();
	let subject_length = len16(subject);
	if trim(subject).is_empty() {
		total += -1.5;
		items.push(
			CheckItem::new(
				"body-no-subject",
				"Subject line missing",
				-1.5,
				CheckStatus::Fail,
				"Email has no subject header.",
			)
			.recommendations(vec!["Always provide a clear subject line.".into()]),
		);
	} else if subject_length > 75 {
		total += -0.3;
		items.push(
			CheckItem::new(
				"body-subject-length",
				format!("Subject line is long ({subject_length} characters)"),
				-0.3,
				CheckStatus::Warn,
				format!("Subject line is {subject_length} characters. Mobile inboxes typically truncate subjects over 50–60 characters."),
			)
			.recommendations(vec!["Keep subject lines between 30 and 60 characters.".into()]),
		);
	} else {
		items.push(CheckItem::new(
			"body-subject-clean",
			format!("Subject line length ({subject_length} characters)"),
			0.0,
			CheckStatus::Pass,
			format!("\"{subject}\" is well-sized for inbox previews."),
		));
	}

	let status = if total <= -1.5 {
		CheckStatus::Fail
	} else if total < 0.0 {
		CheckStatus::Warn
	} else {
		CheckStatus::Pass
	};
	CategoryResult {
		id: "body".into(),
		title: "Message Body & MIME".into(),
		mark: total.max(-4.0),
		status,
		items,
	}
}
