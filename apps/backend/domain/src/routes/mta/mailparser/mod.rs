//! mailparser's `simpleParser`, as log-incoming used it (`parsed.text`,
//! `parsed.html`, `parsed.subject`, `parsed.from.value[0].address`).
//!
//! Copied unchanged from the tools service's faithful port
//! (`apps/backend/tools/src/routes/tools/deliverability_test/{mime,html,js}`
//! and `spam_check/js`): mailsplit's splitting, mailparser's decoding and
//! text/HTML assembly (alternatives kept apart, HTML-only messages converted
//! with html-to-text 9 defaults, `cid:` images inlined), and the JS string
//! semantics they rely on. Only the module paths changed. The analyzer
//! extras `parse_mime` also fills (Received, rspamd headers) are unused here.

#![allow(dead_code)]

pub mod html;
pub mod js;
pub mod mime;
pub mod spam_js;

/// What log-incoming reads from `simpleParser(rawMessage)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
	/// `parsed.text || ""`.
	pub text: String,
	/// `(parsed.html as string) || ""`.
	pub html: String,
	/// `parsed.subject` (empty when absent).
	pub subject: String,
	/// `parsed.from?.value[0]?.address` (empty when absent).
	pub from_address: String,
	/// `parsed.from?.value[0]?.name`, decoded (empty when absent). Read by
	/// the display-name brand-spoof check.
	pub from_name: String,
}

/// `simpleParser(raw)`; the error is mailparser's failure message.
pub fn simple_parser(raw: &str) -> Result<Parsed, &'static str> {
	let email = mime::parse_mime(raw).map_err(|error| error.0)?;
	Ok(Parsed {
		text: email.text,
		html: email.html,
		subject: email.subject,
		from_address: email.from.address,
		from_name: email.from.name,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reads_text_html_subject_and_from() {
		let raw = "From: \"Jane\" <Jane@Example.com>\r\nTo: a@b.co\r\nSubject: =?UTF-8?Q?Hi_there?=\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHello\r\n--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Hello</p>\r\n--b--\r\n";
		let parsed = simple_parser(raw).unwrap();
		assert_eq!(parsed.subject, "Hi there");
		assert_eq!(parsed.from_address, "Jane@Example.com");
		assert_eq!(parsed.from_name, "Jane");
		assert_eq!(parsed.text, "Hello");
		assert_eq!(parsed.html, "<p>Hello</p>");
	}

	#[test]
	fn html_only_messages_get_converted_text() {
		let raw = "From: a@b.co\r\nSubject: x\r\nContent-Type: text/html\r\n\r\n<p>Hi <a href=\"https://x.example\">there</a></p>\r\n";
		let parsed = simple_parser(raw).unwrap();
		assert_eq!(parsed.text, "Hi there [https://x.example]");
	}
}
