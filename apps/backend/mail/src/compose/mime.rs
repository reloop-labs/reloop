//! `buildRfcMessage` (`lib/kumomta-client.ts`): the RFC 5322 message, one
//! `<uuid@sender-domain>` Message-ID for the sent message and its
//! Sent-folder copy, the copy without internal headers and with Bcc kept.
//! Tracking injection happens upstream (step 5b); this only composes.
//!
//! The TS composed with nodemailer 6.9.7's `MailComposer`. Its output (tree
//! shape, header order and casing, address rendering, encodings, folding)
//! is reproduced by a port of the parts it used ([`address`], [`funcs`],
//! [`node`]) rather than `lettre`, which refuses inputs nodemailer accepted
//! (a `From` list, for one) and formats headers differently. Content is
//! always inline: files and URLs named in the message are never read
//! (`disableFileAccess`, `disableUrlAccess`); attachments are materialized
//! first by [`super::attachments`].

pub mod funcs;
pub mod node;

use std::sync::{Arc, LazyLock};

use regex::Regex;
use reloop_service::ApiError;
use reloop_webhook_delivery::http::PinnedClient;

use self::{
	funcs::{detect_extension, detect_mime_type},
	node::{Content, HeaderValue, MimeNode, Root},
};
use super::{
	attachments::{
		MaterializeOptions, MaterializedAttachment, UploadServiceStoreOptions,
		create_upload_service_store, materialize_attachments, upload_service_url,
	},
	to_bare_email,
};
use crate::models::{AttachmentInput, HeaderMap, OneOrMany};

/// Internal routing headers: read by the outbound MTA, never kept in Sent.
static INTERNAL_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"(?i)^x-(api-key|org-id|domain-id|email-log-id|reloop-)").unwrap()
});

/// `mailOptions` for `MailComposer`.
#[derive(Debug, Clone, Default)]
pub struct MailOptions {
	pub from: String,
	pub to: Option<OneOrMany>,
	pub subject: Option<String>,
	pub text: Option<String>,
	pub html: Option<String>,
	pub reply_to: Option<OneOrMany>,
	pub cc: Option<OneOrMany>,
	pub bcc: Option<OneOrMany>,
	pub headers: Option<HeaderMap>,
	pub attachments: Vec<MaterializedAttachment>,
	pub message_id: Option<String>,
}

/// An alternative or attachment ready for `_createContentNode`.
#[derive(Debug, Clone)]
struct Element {
	content_type: String,
	content_disposition: Option<String>,
	content_transfer_encoding: Option<String>,
	filename: Option<String>,
	cid: Option<String>,
	content: Arc<Content>,
}

fn truthy(value: Option<&str>) -> bool {
	value.is_some_and(|v| !v.is_empty())
}

/// `this.mail[key]` truthiness for address fields (`""` is falsy, any
/// array is truthy).
fn address_value(value: Option<&OneOrMany>) -> Option<HeaderValue> {
	match value? {
		OneOrMany::One(v) if v.is_empty() => None,
		OneOrMany::One(v) => Some(HeaderValue::Str(v.clone())),
		OneOrMany::Many(list) => Some(HeaderValue::List(list.clone())),
	}
}

/// `MailComposer`: compiles mail options into a MIME tree.
struct Composer<'a> {
	mail: &'a MailOptions,
	root: Root,
	alternatives: Vec<Element>,
	/// Index of the HTML alternative.
	html_node: Option<usize>,
	attached: Vec<Element>,
	related: Vec<Element>,
	use_related: bool,
	use_alternative: bool,
}

impl<'a> Composer<'a> {
	/// `getAlternatives`: text, then HTML.
	fn alternatives(mail: &MailOptions) -> Vec<Element> {
		let mut out = Vec::new();
		for (value, content_type) in [
			(&mail.text, "text/plain; charset=utf-8"),
			(&mail.html, "text/html; charset=utf-8"),
		] {
			if let Some(value) = value.as_deref().filter(|v| !v.is_empty()) {
				out.push(Element {
					content_type: content_type.into(),
					content_disposition: None,
					content_transfer_encoding: None,
					filename: None,
					cid: None,
					content: Arc::new(Content::Text(value.to_string())),
				});
			}
		}
		out
	}

	/// `getAttachments(findRelated)`: `(attached, related)`.
	fn attachments(mail: &MailOptions, find_related: bool) -> (Vec<Element>, Vec<Element>) {
		let all: Vec<Element> = mail
			.attachments
			.iter()
			.enumerate()
			.map(|(i, att)| {
				let content_type = match att.content_type.as_deref().filter(|c| !c.is_empty()) {
					Some(content_type) => content_type.to_string(),
					None => detect_mime_type(
						att.filename
							.as_deref()
							.filter(|f| !f.is_empty())
							.unwrap_or("bin"),
					),
				};
				let is_message = content_type.to_ascii_lowercase().starts_with("message/");
				let is_image = content_type.to_ascii_lowercase().starts_with("image/");
				let cid = att.cid.clone().filter(|c| !c.is_empty());
				let content_disposition = if is_message || (is_image && cid.is_some()) {
					"inline"
				} else {
					"attachment"
				};
				let filename = match att.filename.as_deref().filter(|f| !f.is_empty()) {
					Some(filename) => Some(filename.to_string()),
					None if !is_message => {
						let mut name = format!("attachment-{}", i + 1);
						if !name.contains('.') {
							name.push('.');
							name.push_str(&detect_extension(&content_type));
						}
						Some(name)
					}
					None => None,
				};
				Element {
					content_type,
					content_disposition: Some(content_disposition.into()),
					content_transfer_encoding: Some("base64".into()),
					filename,
					cid,
					content: att.content.clone(),
				}
			})
			.collect();
		if !find_related {
			return (all, Vec::new());
		}
		all.into_iter().partition(|a| a.cid.is_none())
	}

	fn new(mail: &'a MailOptions, root: Root) -> Self {
		let alternatives = Self::alternatives(mail);
		let html_node = alternatives
			.iter()
			.rposition(|a| a.content_type.to_ascii_lowercase().starts_with("text/html"));
		let (attached, related) = Self::attachments(mail, html_node.is_some());
		Self {
			mail,
			root,
			use_related: html_node.is_some() && !related.is_empty(),
			use_alternative: alternatives.len() > 1,
			alternatives,
			html_node,
			attached,
			related,
		}
	}

	/// `compile()`.
	fn compile(mut self) -> (MimeNode, Root) {
		let use_mixed =
			self.attached.len() > 1 || (!self.alternatives.is_empty() && self.attached.len() == 1);
		let mut message = if use_mixed {
			self.create_mixed()
		} else if self.use_alternative {
			self.create_alternative(true)
		} else if self.use_related {
			self.create_related(true)
		} else {
			let element = self
				.alternatives
				.first()
				.or(self.attached.first())
				.cloned()
				.unwrap_or(Element {
					content_type: "text/plain".into(),
					content_disposition: None,
					content_transfer_encoding: None,
					filename: None,
					cid: None,
					content: Arc::new(Content::Text(String::new())),
				});
			self.create_content_node(true, &element)
		};

		// Custom headers.
		if let Some(headers) = &self.mail.headers {
			for (name, value) in headers.iter() {
				message.add_header(name, HeaderValue::Str(value.to_string()));
			}
		}

		// Headers on the root node always override custom headers.
		let mail = self.mail;
		let fields: [(&str, Option<HeaderValue>); 7] = [
			(
				"from",
				truthy(Some(&mail.from)).then(|| HeaderValue::Str(mail.from.clone())),
			),
			("to", address_value(mail.to.as_ref())),
			("cc", address_value(mail.cc.as_ref())),
			("bcc", address_value(mail.bcc.as_ref())),
			("reply-to", address_value(mail.reply_to.as_ref())),
			(
				"subject",
				mail.subject
					.clone()
					.filter(|s| !s.is_empty())
					.map(HeaderValue::Str),
			),
			(
				"message-id",
				mail.message_id
					.clone()
					.filter(|s| !s.is_empty())
					.map(HeaderValue::Str),
			),
		];
		for (name, value) in fields {
			if let Some(value) = value {
				message.set_header(name, value);
			}
		}

		// ensure Message-Id value
		message.message_id();
		(message, self.root)
	}

	/// `_createMixed` (always the root). Each `_create*` numbers its node
	/// before its children, as `createChild` + `appendChild` did.
	fn create_mixed(&mut self) -> MimeNode {
		let mut node = MimeNode::new(&mut self.root, Some("multipart/mixed"), None, true);
		if self.use_alternative {
			let child = self.create_alternative(false);
			node.children.push(child);
		} else if self.use_related {
			let child = self.create_related(false);
			node.children.push(child);
		}
		let alternatives: Vec<(usize, Element)> = if self.use_alternative {
			Vec::new()
		} else {
			self.alternatives.iter().cloned().enumerate().collect()
		};
		for (i, element) in alternatives {
			// The HTML node of a related subpart is already in it.
			if !self.use_related || Some(i) != self.html_node {
				let child = self.create_content_node(false, &element);
				node.children.push(child);
			}
		}
		for element in self.attached.clone() {
			let child = self.create_content_node(false, &element);
			node.children.push(child);
		}
		node
	}

	/// `_createAlternative`.
	fn create_alternative(&mut self, is_root: bool) -> MimeNode {
		let mut node = MimeNode::new(&mut self.root, Some("multipart/alternative"), None, is_root);
		for (i, alternative) in self.alternatives.clone().into_iter().enumerate() {
			let child = if self.use_related && Some(i) == self.html_node {
				self.create_related(false)
			} else {
				self.create_content_node(false, &alternative)
			};
			node.children.push(child);
		}
		node
	}

	/// `_createRelated`.
	fn create_related(&mut self, is_root: bool) -> MimeNode {
		let mut node = MimeNode::new(
			&mut self.root,
			Some("multipart/related; type=\"text/html\""),
			None,
			is_root,
		);
		if let Some(html) = self
			.html_node
			.and_then(|i| self.alternatives.get(i).cloned())
		{
			let child = self.create_content_node(false, &html);
			node.children.push(child);
		}
		for element in self.related.clone() {
			let child = self.create_content_node(false, &element);
			node.children.push(child);
		}
		node
	}

	/// `_createContentNode`.
	fn create_content_node(&mut self, is_root: bool, element: &Element) -> MimeNode {
		let mut node = MimeNode::new(
			&mut self.root,
			Some(&element.content_type),
			element.filename.as_deref(),
			is_root,
		);
		if let Some(cid) = &element.cid {
			node.set_header(
				"Content-Id",
				HeaderValue::Str(format!("<{}>", cid.replace(['<', '>'], ""))),
			);
		}
		if let Some(encoding) = &element.content_transfer_encoding {
			node.set_header(
				"Content-Transfer-Encoding",
				HeaderValue::Str(encoding.clone()),
			);
		}
		let is_text = element
			.content_type
			.to_ascii_lowercase()
			.starts_with("text/");
		if !is_text || element.content_disposition.is_some() {
			let is_image = element
				.content_type
				.to_ascii_lowercase()
				.starts_with("image/");
			let disposition = element.content_disposition.clone().unwrap_or_else(|| {
				if element.cid.is_some() && is_image {
					"inline".into()
				} else {
					"attachment".into()
				}
			});
			node.set_header("Content-Disposition", HeaderValue::Str(disposition));
		}
		node.set_content(element.content.clone());
		node
	}
}

/// `new MailComposer(options).compile()`, then `.build()` (with `keepBcc`
/// for the sender's copy).
pub fn compose(mail: &MailOptions, keep_bcc: bool) -> String {
	compose_with_root(mail, Root::new(keep_bcc))
}

fn compose_with_root(mail: &MailOptions, root: Root) -> String {
	let (message, root) = Composer::new(mail, root).compile();
	message.build(&root)
}

/// `buildRfcMessage`'s inputs (`SendEmailOptions`).
#[derive(Debug, Clone, Default)]
pub struct BuildOptions<'a> {
	pub from: &'a str,
	pub to: Option<&'a OneOrMany>,
	pub subject: &'a str,
	pub text: Option<&'a str>,
	pub html: Option<&'a str>,
	pub reply_to: Option<&'a OneOrMany>,
	pub cc: Option<&'a OneOrMany>,
	pub bcc: Option<&'a OneOrMany>,
	pub custom_headers: Option<&'a HeaderMap>,
	pub attachments: Option<&'a [AttachmentInput]>,
	/// File a copy in the sender's Sent folder: the untracked bodies the
	/// sender wrote (`sentCopy.html ?? html`, `sentCopy.text ?? text`).
	pub sent_copy: Option<SentCopyBodies<'a>>,
	pub cookie: Option<&'a str>,
	pub request_api_key: Option<&'a str>,
	pub user_id: Option<&'a str>,
	pub organization_id: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SentCopyBodies<'a> {
	pub html: Option<&'a str>,
	pub text: Option<&'a str>,
}

/// What `buildRfcMessage` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltMessage {
	pub content: String,
	pub sent_copy: Option<String>,
	pub rfc_message_id: String,
}

/// Where attachments are loaded from (`mailConfig.BASE_URL`,
/// `RELOOP_INTERNAL_SECRET`).
#[derive(Debug, Clone, Copy)]
pub struct UploadConfig<'a> {
	pub base_url: &'a str,
	pub internal_secret: &'a str,
}

/// `buildRfcMessage(options, { maxAttachmentBytes, planId })`.
pub async fn build_rfc_message(
	options: &BuildOptions<'_>,
	upload: UploadConfig<'_>,
	max_attachment_bytes: Option<i64>,
	plan_id: Option<&str>,
) -> Result<BuiltMessage, ApiError> {
	let attachments = match options.attachments.filter(|a| !a.is_empty()) {
		Some(attachments) => {
			let store = create_upload_service_store(UploadServiceStoreOptions {
				cookie: options.cookie,
				api_key: options.request_api_key,
				internal_secret: Some(upload.internal_secret),
				user_id: options.user_id,
				organization_id: options.organization_id,
				max_bytes: max_attachment_bytes,
				base_url: upload_service_url(upload.base_url),
			});
			materialize_attachments(
				attachments,
				&store,
				PinnedClient::shared(),
				MaterializeOptions {
					max_bytes: max_attachment_bytes,
					plan_id,
				},
			)
			.await?
		}
		None => Vec::new(),
	};
	Ok(build_with_attachments(options, attachments))
}

/// The synchronous half of [`build_rfc_message`], once attachments are
/// loaded.
pub fn build_with_attachments(
	options: &BuildOptions<'_>,
	attachments: Vec<MaterializedAttachment>,
) -> BuiltMessage {
	// One Message-ID for the sent message and its Sent-folder copy, so
	// replies thread against both.
	let bare = to_bare_email(options.from);
	let sender_domain = bare
		.split('@')
		.nth(1)
		.filter(|d| !d.is_empty())
		.unwrap_or("reloop.sh");
	let rfc_message_id = format!("<{}@{sender_domain}>", uuid::Uuid::new_v4());

	let mail = MailOptions {
		from: options.from.to_string(),
		to: options.to.cloned(),
		subject: Some(options.subject.to_string()),
		text: options.text.map(str::to_string),
		html: options.html.map(str::to_string),
		reply_to: options.reply_to.cloned(),
		cc: options.cc.cloned(),
		bcc: options.bcc.cloned(),
		headers: options.custom_headers.cloned(),
		attachments,
		message_id: Some(rfc_message_id.clone()),
	};
	let content = compose(&mail, false);

	// Attachments are never streams here, so a copy can always be built.
	let sent_copy = options.sent_copy.map(|copy| {
		let headers = HeaderMap(
			options
				.custom_headers
				.map(|h| {
					h.iter()
						.filter(|(name, _)| !INTERNAL_HEADER_RE.is_match(name))
						.map(|(k, v)| (k.to_string(), v.to_string()))
						.collect()
				})
				.unwrap_or_default(),
		);
		let copy_mail = MailOptions {
			html: copy.html.map(str::to_string).or_else(|| mail.html.clone()),
			text: copy.text.map(str::to_string).or_else(|| mail.text.clone()),
			headers: Some(headers),
			..mail.clone()
		};
		// The sender's copy keeps Bcc, like every mail client's Sent folder.
		compose(&copy_mail, true)
	});

	BuiltMessage {
		content,
		sent_copy,
		rfc_message_id,
	}
}

/// `new MailComposer({ from, to, subject, text, attachments }).compile().build()`.
#[cfg(test)]
pub fn compose_for_test(
	from: &str,
	to: &str,
	subject: &str,
	text: &str,
	attachments: Vec<MaterializedAttachment>,
) -> String {
	compose(
		&MailOptions {
			from: from.into(),
			to: Some(OneOrMany::One(to.into())),
			subject: Some(subject.into()),
			text: Some(text.into()),
			attachments,
			..Default::default()
		},
		false,
	)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::addressparser::addressparser_flat;
	use crate::compose::attachments::AttachmentContent;

	/// Unfolded value of a header in a built message (sender-spoofing).
	fn header_value(source: &str, name: &str) -> Option<String> {
		let head = source
			.split("\r\n\r\n")
			.next()
			.unwrap_or("")
			.replace("\r\n ", " ")
			.replace("\r\n\t", " ");
		let prefix = format!("{}:", name.to_lowercase());
		head.split("\r\n")
			.find(|line| line.to_lowercase().starts_with(&prefix))
			.map(|line| line[prefix.len()..].trim().to_string())
	}

	/// `header(source, name)` of sent-copy.test.ts: the first matching line,
	/// not unfolded.
	fn header(source: &str, name: &str) -> Option<String> {
		let prefix = format!("{}:", name.to_lowercase());
		source
			.split(['\r', '\n'])
			.find(|line| line.to_lowercase().starts_with(&prefix))
			.map(|line| line[prefix.len()..].trim().to_string())
	}

	fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
		HeaderMap(
			pairs
				.iter()
				.map(|(k, v)| (k.to_string(), v.to_string()))
				.collect(),
		)
	}

	fn one(s: &str) -> OneOrMany {
		OneOrMany::One(s.into())
	}

	// ── test/sent-copy.test.ts ──

	struct Base {
		to: OneOrMany,
		bcc: OneOrMany,
		headers: HeaderMap,
	}

	fn base() -> Base {
		Base {
			to: one("customer@example.org"),
			bcc: one("audit@example.org"),
			headers: headers(&[
				("X-Api-Key", "rl_prod_secret"),
				("X-Org-ID", "org_1"),
				("X-Email-Log-ID", "eml_1"),
				("X-Reloop-TLS-Mode", "opportunistic"),
				("In-Reply-To", "<root@example.org>"),
			]),
		}
	}

	fn base_options<'a>(b: &'a Base) -> BuildOptions<'a> {
		BuildOptions {
			from: "agent@example.com",
			to: Some(&b.to),
			bcc: Some(&b.bcc),
			subject: "Hello",
			html: Some(r#"<p>Hi</p><img src="https://link.reloop.sh/open/abc" />"#),
			text: Some("Hi"),
			custom_headers: Some(&b.headers),
			..Default::default()
		}
	}

	#[test]
	fn no_sent_copy_unless_asked() {
		let b = base();
		let built = build_with_attachments(&base_options(&b), Vec::new());
		assert_eq!(built.sent_copy, None);
		assert_eq!(
			header(&built.content, "Message-ID").as_deref(),
			Some(built.rfc_message_id.as_str())
		);
	}

	#[test]
	fn sent_copy_shares_the_message_id_keeps_bcc_drops_internal_headers_and_tracking() {
		let b = base();
		let built = build_with_attachments(
			&BuildOptions {
				sent_copy: Some(SentCopyBodies {
					html: Some("<p>Hi</p>"),
					text: Some("Hi"),
				}),
				..base_options(&b)
			},
			Vec::new(),
		);
		let copy = built.sent_copy.clone().unwrap_or_default();

		let id = &built.rfc_message_id;
		assert!(id.starts_with('<') && id.ends_with("@example.com>"));
		let uuid = &id[1..id.len() - "@example.com>".len()];
		assert_eq!(uuid.len(), 36);
		assert!(uuid.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));
		assert_eq!(
			header(&built.content, "Message-ID").as_deref(),
			Some(id.as_str())
		);
		assert_eq!(header(&copy, "Message-ID").as_deref(), Some(id.as_str()));

		// Bcc never goes out on the wire, but stays on the sender's copy.
		assert_eq!(header(&built.content, "Bcc"), None);
		assert_eq!(header(&copy, "Bcc").as_deref(), Some("audit@example.org"));

		// The outbound MTA needs the routing headers; the mailbox must never
		// see them.
		assert_eq!(
			header(&built.content, "X-Api-Key").as_deref(),
			Some("rl_prod_secret")
		);
		for name in [
			"X-Api-Key",
			"X-Org-ID",
			"X-Email-Log-ID",
			"X-Reloop-TLS-Mode",
		] {
			assert_eq!(header(&copy, name), None, "{name}");
		}
		assert_eq!(
			header(&copy, "In-Reply-To").as_deref(),
			Some("<root@example.org>")
		);

		// The copy is what the sender wrote, without the tracking pixel.
		assert!(built.content.contains("link.reloop.sh/open"));
		assert!(!copy.contains("link.reloop.sh/open"));
	}

	// ── test/sender-spoofing.test.ts (the buildRfcMessage half) ──

	fn build_from(from: &str, custom: Option<&HeaderMap>) -> BuiltMessage {
		let to = one("customer@customer.org");
		build_with_attachments(
			&BuildOptions {
				from,
				to: Some(&to),
				subject: "Hi",
				text: Some("Hi"),
				custom_headers: custom,
				..Default::default()
			},
			Vec::new(),
		)
	}

	#[test]
	fn a_custom_reply_to_would_otherwise_reach_the_wire() {
		let custom = headers(&[("Reply-To", "attacker@bank.com")]);
		let built = build_from("me@mine.com", Some(&custom));
		assert_eq!(
			header_value(&built.content, "Reply-To").as_deref(),
			Some("attacker@bank.com")
		);
	}

	#[test]
	fn the_mime_builder_renders_a_list_as_several_from_addresses() {
		let built = build_from("ceo@victim.com, Me <me@mine.com>", None);
		let rendered =
			addressparser_flat(&header_value(&built.content, "From").unwrap_or_default());
		assert!(rendered.iter().any(|(_, a)| a == "ceo@victim.com"));
	}

	#[test]
	fn accepted_from_values_build_a_single_from() {
		for from in [
			"me@mine.com",
			"Me <me@mine.com>",
			"\"Doe, John\" <me@mine.com>",
			"me@mine.com <me@mine.com>",
			"Team @ Mine <me@mine.com>",
		] {
			let built = build_from(from, None);
			let rendered =
				addressparser_flat(&header_value(&built.content, "From").unwrap_or_default());
			let addresses: Vec<&str> = rendered.iter().map(|(_, a)| a.as_str()).collect();
			assert_eq!(addresses, ["me@mine.com"], "{from}");
		}
	}

	// ── byte-for-byte against nodemailer 6.9.7 (testdata/*.eml, made by
	// MailComposer with baseBoundary "b0b0b0b0b0b0b0b0" and Date fixed at
	// 2026-08-05T11:52:01Z) ──

	fn golden_root(keep_bcc: bool) -> Root {
		use chrono::TimeZone;
		Root {
			base_boundary: "b0b0b0b0b0b0b0b0".into(),
			boundary_prefix: "--_NmP".into(),
			keep_bcc,
			date: chrono::Utc.with_ymd_and_hms(2026, 8, 5, 11, 52, 1).unwrap(),
			counter: 0,
		}
	}

	fn many(items: &[&str]) -> OneOrMany {
		OneOrMany::Many(items.iter().map(|s| s.to_string()).collect())
	}

	fn bytes_att(
		filename: Option<&str>,
		bytes: Vec<u8>,
		content_type: Option<&str>,
		cid: Option<&str>,
	) -> MaterializedAttachment {
		MaterializedAttachment {
			filename: filename.map(str::to_string),
			content: Arc::new(AttachmentContent::Bytes(bytes)),
			content_type: content_type.map(str::to_string),
			cid: cid.map(str::to_string),
		}
	}

	fn golden_cases() -> Vec<(&'static str, MailOptions)> {
		let base = |from: &str, to: OneOrMany, subject: &str, id: &str| MailOptions {
			from: from.into(),
			to: Some(to),
			subject: Some(subject.into()),
			message_id: Some(id.into()),
			..Default::default()
		};
		vec![
			(
				"text_only",
				MailOptions {
					text: Some("Hi".into()),
					..base("Me <me@mine.com>", one("customer@customer.org"), "Hi", "<id-1@mine.com>")
				},
			),
			(
				"alternative",
				MailOptions {
					text: Some("Hi".into()),
					html: Some("<p>Hi</p>".into()),
					..base("Me <me@mine.com>", many(&["a@x.org", "B <b@x.org>"]), "Hello there", "<id-2@mine.com>")
				},
			),
			(
				"mixed",
				MailOptions {
					text: Some("Hi".into()),
					html: Some("<p>Hi</p>".into()),
					attachments: vec![bytes_att(
						Some("invoice.pdf"),
						b"%PDF-1.4 test attachment".to_vec(),
						Some("application/pdf"),
						None,
					)],
					..base("a@example.com", one("b@example.com"), "Grüße aus Köln", "<id-3@example.com>")
				},
			),
			(
				"related",
				MailOptions {
					html: Some(r#"<p><img src="cid:logo"></p>"#.into()),
					attachments: vec![
						bytes_att(Some("logo.png"), vec![7; 200], Some("image/png"), Some("logo")),
						bytes_att(
							Some("résumé final version 2026 with a very long name.pdf"),
							vec![1; 100],
							None,
							None,
						),
						MaterializedAttachment {
							filename: None,
							content: Arc::new(AttachmentContent::Text(
								"plain text attachment body".into(),
							)),
							content_type: None,
							cid: None,
						},
					],
					..base("\"Doe, John\" <me@mine.com>", one("x@y.co"), "Logo", "<id-4@mine.com>")
				},
			),
			(
				"headers",
				MailOptions {
					cc: Some(many(&["c1@x.org", "c2@x.org"])),
					bcc: Some(one("audit@example.org")),
					reply_to: Some(many(&["help@mine.com", "Support <s@mine.com>"])),
					text: Some("line one\nline two that is definitely much longer than seventy six characters, so it needs quoted printable or wrapping\n".into()),
					html: Some("<p>Ünïcödé body — with “quotes” and emoji 😀</p>".into()),
					headers: Some(headers(&[
						("X-Org-ID", "org_1"),
						("X-Domain-ID", "dom_1"),
						("X-Email-Log-ID", "eml_1"),
						("X-Api-Key", "rl_key"),
						("X-Reloop-TLS-Mode", "opportunistic"),
						("In-Reply-To", "<root@example.org>"),
						("References", "<a@x> <b@y>"),
						("X-Long", "word ".repeat(30).trim()),
						("X-Unicode", "Grüße"),
						("reply-to", "ignored@x.org"),
					])),
					..base(
						"Jõgeva Spaß <news@jõgeva.ee>",
						one("customer@customer.org"),
						"A rather long subject line that goes on and on past the seventy six character limit for sure",
						"<id-5@mine.com>",
					)
				},
			),
			(
				"unicode_text",
				MailOptions {
					text: Some("こんにちは世界".into()),
					..base("me@mine.com", one("x@y.co"), "日本語の件名", "<id-6@mine.com>")
				},
			),
			(
				"group_from",
				MailOptions {
					text: Some("Hi".into()),
					..base(
						"ceo@victim.com, Me <me@mine.com>",
						one("Team: a@b.co, c@d.co;"),
						"Hi",
						"<id-7@mine.com>",
					)
				},
			),
		]
	}

	#[test]
	fn matches_nodemailer_byte_for_byte() {
		let dir =
			std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/compose/mime/testdata");
		for (name, mail) in golden_cases() {
			for keep_bcc in [false, true] {
				let file = dir.join(format!("{name}{}.eml", if keep_bcc { ".bcc" } else { "" }));
				let want = std::fs::read_to_string(&file).unwrap();
				let got = compose_with_root(&mail, golden_root(keep_bcc));
				assert_eq!(got, want, "{}", file.display());
			}
		}
	}

	// ── nodemailer output shape ──

	#[test]
	fn text_only_message_matches_nodemailer() {
		let built = build_from("Me <me@mine.com>", None);
		let id = built.rfc_message_id.clone();
		let content = built.content;
		let head_end = content.find("\r\n\r\n").unwrap();
		let names: Vec<&str> = content[..head_end]
			.split("\r\n")
			.map(|l| l.split(':').next().unwrap())
			.collect();
		assert_eq!(
			names,
			[
				"Content-Type",
				"From",
				"To",
				"Subject",
				"Message-ID",
				"Content-Transfer-Encoding",
				"Date",
				"MIME-Version"
			]
		);
		assert!(content.starts_with("Content-Type: text/plain; charset=utf-8\r\nFrom: Me <me@mine.com>\r\nTo: customer@customer.org\r\nSubject: Hi\r\n"));
		assert!(content.contains(&format!(
			"Message-ID: {id}\r\nContent-Transfer-Encoding: 7bit\r\nDate: "
		)));
		assert!(content.ends_with("MIME-Version: 1.0\r\n\r\nHi\r\n"));
	}
}
