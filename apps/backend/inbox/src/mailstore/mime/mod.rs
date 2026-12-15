//! mailparser's `simpleParser`, for message content (`content.ts`), header
//! parsing (`message-index.ts`), forwards (`service.ts`) and legacy
//! attachments (`inbound_attachment_content.rs`).
//!
//! A copy of the tools service's faithful port
//! (`apps/backend/tools/src/routes/tools/deliverability_test/mime/`): the
//! message is split as mailsplit split it (`splitter`), the parts are
//! decoded as mailparser decoded them (`content`), and the text and HTML
//! bodies are assembled with mailparser's rules: alternatives kept apart,
//! HTML-only messages converted with html-to-text, mixed text and HTML
//! siblings cross-converted, `cid:` images inlined as data URIs. On top of
//! that it builds what the inbox reads from `simpleParser`'s result: the
//! root `headers` map (`processHeaders`), the address lists and the
//! attachments with their bytes, `contentId`, `cid` and MD5 `checksum`.
//!
//! The splitter caps nodes and header size, the HTML walk is iterative with
//! mailparser's depth limit, and every scan is linear.

pub mod address;
pub mod content;
pub mod header;
pub mod html;

pub mod splitter;

use std::{ops::Range, sync::LazyLock};

use base64::Engine;
use md5::{Digest, Md5};
use regex::Regex;
use serde_json::{Map, Value};

use crate::js::{WS_CLASS, binary_to_utf8, is_word, is_ws, trim};

use self::{
	address::{Address, decode_addresses},
	content::{base64_stream, decode_flowed, decode_text, qp_decode},
	header::{HeaderLine, header_value},
	html::{entities::he_encode, html_to_text},
	splitter::{Event, LineKind, Split, SplitNode, detect_mime_type, split},
};

/// `simpleParser` options the inbox uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParseOptions {
	pub skip_html_to_text: bool,
	pub skip_text_to_html: bool,
	pub skip_image_links: bool,
	pub skip_text_links: bool,
	/// Keep `cid:` links in the HTML instead of inlining them as `data:` URIs.
	pub keep_cid_links: bool,
}

/// One address of an address header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAddress {
	/// As parsed (not lowercased); empty for a group or a bad entry.
	pub address: String,
	pub name: String,
	/// A group entry (`{ name, group }`, no `address` at all): `value[0]
	/// ?.address` is `undefined` for it rather than `""`.
	pub is_group: bool,
}

/// A mailparser `Attachment`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAttachment {
	pub filename: Option<String>,
	/// `contentType` (may be empty).
	pub content_type: String,
	pub content_disposition: Option<String>,
	/// `contentId`, with its angle brackets.
	pub content_id: Option<String>,
	/// `cid`: `contentId` without angle brackets.
	pub cid: Option<String>,
	/// MD5 of the content, hex.
	pub checksum: String,
	pub size: usize,
	pub content: Vec<u8>,
}

/// A mailparser `ParsedMail`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ParsedMail {
	/// `headers`: lowercase names in message order; values as
	/// `content.ts`'s `headerValue` flattens them.
	pub headers: Map<String, Value>,
	pub subject: Option<String>,
	pub message_id: Option<String>,
	pub in_reply_to: Option<String>,
	pub references: Vec<String>,
	pub date: Option<chrono::DateTime<chrono::Utc>>,
	pub from: Vec<ParsedAddress>,
	pub to: Vec<ParsedAddress>,
	pub cc: Vec<ParsedAddress>,
	pub bcc: Vec<ParsedAddress>,
	pub reply_to: Vec<ParsedAddress>,
	pub text: Option<String>,
	/// `html` when it is a string (`false` in mailparser is `None`).
	pub html: Option<String>,
	pub attachments: Vec<ParsedAttachment>,
}

// ------------------------------------------------------------ mailparser --

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextKind {
	Plain,
	Html,
	DeliveryStatus,
}

struct MpNode {
	split: usize,
	parent: Option<usize>,
	children: Vec<usize>,
	content_type: Option<String>,
	text: Option<TextKind>,
	attachment: Option<usize>,
	show_meta: bool,
	/// Body writes while the decoder is open; `None` for multipart nodes.
	writes: Option<Vec<Range<usize>>>,
	ended: bool,
	text_content: Option<String>,
}

struct MpAttachment {
	content_type: String,
	/// mailsplit's `disposition` (lowercased; `false` is `None`).
	disposition: Option<String>,
	filename: Option<String>,
	/// The last non-empty `Content-ID` value, trimmed.
	content_id: Option<String>,
	cid: Option<String>,
	content: Vec<u8>,
}

/// The values of every `key` header of a node as mailparser's
/// `processHeaders` saw them (unfolded, trimmed, read as UTF-8).
fn values<'a>(lines: &'a [HeaderLine], key: &'a str) -> impl Iterator<Item = String> + 'a {
	lines
		.iter()
		.filter(move |l| l.key == key)
		.map(|l| binary_to_utf8(&header_value(&l.line)))
}

fn addresses(value: &str) -> Vec<Address> {
	let mut parsed = address::parse(value);
	decode_addresses(&mut parsed);
	parsed
}

fn ensure_message_id(value: &str) -> Option<String> {
	if value.is_empty() {
		return None;
	}
	let mut out = String::new();
	if !value.starts_with('<') {
		out.push('<');
	}
	out.push_str(value);
	if !value.ends_with('>') {
		out.push('>');
	}
	Some(out)
}

/// `getAddressesText`.
fn addresses_text(list: &[Address]) -> String {
	list.iter()
		.map(|a| {
			let mut s = String::new();
			if !a.name.is_empty() {
				s.push_str(&format!("\"{}\"", a.name));
				if a.group.is_some() {
					s.push_str(": ");
				}
			}
			if let Some(addr) = a.address.as_deref().filter(|x| !x.is_empty()) {
				if a.name.is_empty() {
					s.push_str(addr);
				} else {
					s.push_str(&format!(" <{addr}>"));
				}
			}
			if let Some(group) = &a.group {
				s.push_str(&addresses_text(group));
				s.push(';');
			}
			s
		})
		.collect::<Vec<_>>()
		.join(", ")
}

/// `getAddressesHTML`.
fn addresses_html(list: &[Address]) -> String {
	list.iter()
		.map(|a| {
			let mut s = String::from("<span class=\"mp_address_group\">");
			if !a.name.is_empty() {
				s.push_str("<span class=\"mp_address_name\">");
				s.push_str(&he_encode(&a.name, false));
				if a.group.is_some() {
					s.push_str(": ");
				}
				s.push_str("</span>");
			}
			if let Some(addr) = a.address.as_deref().filter(|x| !x.is_empty()) {
				let encoded = he_encode(addr, false);
				let link = format!(
					"<a href=\"mailto:{encoded}\" class=\"mp_address_email\">{encoded}</a>"
				);
				if a.name.is_empty() {
					s.push_str(&link);
				} else {
					s.push_str(&format!(" &lt;{link}&gt;"));
				}
			}
			if let Some(group) = &a.group {
				s.push_str(&addresses_html(group));
				s.push(';');
			}
			s.push_str("</span>");
			s
		})
		.collect::<Vec<_>>()
		.join(", ")
}

/// `new Date(value).toUTCString()` for a Date header; an unparseable date
/// is "now", as in mailparser.
fn utc_string(value: &str) -> String {
	let parsed = parse_date(value).unwrap_or_else(chrono::Utc::now);
	parsed.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

fn parse_date(value: &str) -> Option<chrono::DateTime<chrono::Utc>> {
	use chrono::{NaiveDate, TimeZone};
	if let Ok(date) = chrono::DateTime::parse_from_rfc3339(value.trim()) {
		return Some(date.with_timezone(&chrono::Utc));
	}
	let cleaned = value.replace(',', " ");
	let mut tokens: Vec<&str> = cleaned.split_whitespace().collect();
	if tokens
		.first()
		.is_some_and(|t| t.chars().all(|c| c.is_ascii_alphabetic()) && t.len() >= 3)
	{
		tokens.remove(0);
	}
	let day: u32 = tokens.first()?.parse().ok()?;
	let month = match tokens.get(1)?.get(..3)?.to_ascii_lowercase().as_str() {
		"jan" => 1,
		"feb" => 2,
		"mar" => 3,
		"apr" => 4,
		"may" => 5,
		"jun" => 6,
		"jul" => 7,
		"aug" => 8,
		"sep" => 9,
		"oct" => 10,
		"nov" => 11,
		"dec" => 12,
		_ => return None,
	};
	let mut year: i32 = tokens.get(2)?.parse().ok()?;
	if year < 50 {
		year += 2000;
	} else if year < 100 {
		year += 1900;
	}
	let time: Vec<u32> = tokens
		.get(3)
		.map(|t| t.split(':').filter_map(|p| p.parse().ok()).collect())
		.unwrap_or_default();
	let offset_minutes: i64 = match tokens.get(4).copied() {
		Some(zone) if zone.starts_with('+') || zone.starts_with('-') => {
			let digits: String = zone[1..].chars().filter(char::is_ascii_digit).collect();
			let n: i64 = digits.parse().ok()?;
			let minutes = (n / 100) * 60 + n % 100;
			if zone.starts_with('-') {
				-minutes
			} else {
				minutes
			}
		}
		Some("EST") => -300,
		Some("EDT") => -240,
		Some("CST") => -360,
		Some("CDT") => -300,
		Some("MST") => -420,
		Some("MDT") => -360,
		Some("PST") => -480,
		Some("PDT") => -420,
		_ => 0,
	};
	let naive = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(
		*time.first().unwrap_or(&0),
		*time.get(1).unwrap_or(&0),
		*time.get(2).unwrap_or(&0),
	)?;
	let utc = chrono::Utc.from_utc_datetime(&naive) - chrono::Duration::minutes(offset_minutes);
	Some(utc)
}

/// Text links for `textToHtml`: `http://` and `https://` URLs. linkify-it
/// also linked bare domains and e-mail addresses; only mixed (not
/// alternative) text + HTML messages are affected.
fn find_links(text: &str) -> Vec<(usize, usize)> {
	let lower = text.to_ascii_lowercase();
	let mut links = Vec::new();
	let mut from = 0;
	while let Some(found) = lower[from..].find("http") {
		let start = from + found;
		let rest = &lower[start..];
		let scheme = if rest.starts_with("https://") {
			8
		} else if rest.starts_with("http://") {
			7
		} else {
			from = start + 4;
			continue;
		};
		if start > 0 && is_word(text[..start].chars().next_back()) {
			from = start + scheme;
			continue;
		}
		let mut end = start + scheme;
		for (offset, c) in text[end..].char_indices() {
			if is_ws(c) || c == '<' || c == '>' || c.is_control() {
				end = start + scheme + offset;
				break;
			}
			end = start + scheme + offset + c.len_utf8();
		}
		// Trailing punctuation and unbalanced closers are not part of it.
		// Counts are kept as characters are dropped, so a long run of
		// closers stays linear.
		let body = &text[start..end];
		let count = |c: char| body.matches(c).count();
		let mut counts = [
			('(', count('(')),
			(')', count(')')),
			('[', count('[')),
			(']', count(']')),
			('{', count('{')),
			('}', count('}')),
			('"', count('"')),
		];
		let get = |counts: &[(char, usize); 7], c: char| {
			counts.iter().find(|(k, _)| *k == c).map_or(0, |(_, n)| *n)
		};
		while let Some(last) = text[start + scheme..end].chars().next_back() {
			let unbalanced =
				|open: char, close: char| last == close && get(&counts, close) > get(&counts, open);
			let drop = matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\'')
				|| (last == '"' && get(&counts, '"') % 2 == 1)
				|| unbalanced('(', ')')
				|| unbalanced('[', ']')
				|| unbalanced('{', '}');
			if !drop {
				break;
			}
			if let Some(slot) = counts.iter_mut().find(|(k, _)| *k == last) {
				slot.1 -= 1;
			}
			end -= last.len_utf8();
		}
		if end > start + scheme {
			links.push((start, end));
		}
		from = end.max(start + scheme);
	}
	links
}

/// mailparser `textToHtml`: `""` with `skipTextToHtml`, no links with
/// `skipTextLinks`.
fn text_to_html(text: &str, options: &ParseOptions) -> String {
	if options.skip_text_to_html {
		return String::new();
	}
	let links = if options.skip_text_links {
		Vec::new()
	} else {
		find_links(text)
	};
	let encoded = if links.is_empty() {
		he_encode(text, true)
	} else {
		let mut out = String::new();
		let mut last = 0;
		for (start, end) in links {
			if last < start {
				out.push_str(&he_encode(&text[last..start], true));
			}
			let url = &text[start..end];
			out.push_str(&format!(
				"<a href=\"{}\">{}</a>",
				url.replace('"', "&quot;"),
				he_encode(url, true)
			));
			last = end;
		}
		out.push_str(&he_encode(&text[last..], true));
		out
	};
	let normalized = encoded.replace("\r\n", "\n");
	let trimmed = trim(&normalized);
	let stripped: Vec<String> = trimmed
		.split('\n')
		.map(content::strip_trailing_blanks_js)
		.collect();
	let stripped = stripped.join("\n");
	let stripped = trim(&stripped);
	static PARAGRAPHS: LazyLock<Regex> =
		LazyLock::new(|| Regex::new(r"\n\n+").expect("valid regex"));
	let paragraphs = PARAGRAPHS.replace_all(stripped, "</p><p>");
	let paragraphs = trim(&paragraphs);
	format!("<p>{}</p>", paragraphs.replace('\n', "<br/>"))
}

struct Mail<'a> {
	options: ParseOptions,
	raw: &'a [u8],
	split: Split,
	nodes: Vec<MpNode>,
	tree: Option<usize>,
	curnode: Option<usize>,
	root_split: Option<usize>,
	attachments: Vec<MpAttachment>,
	has_text: bool,
	has_html: bool,
}

impl Mail<'_> {
	fn split_node(&self, id: usize) -> &SplitNode {
		&self.split.nodes[id]
	}

	fn headers_of(&self, split_id: usize) -> &[HeaderLine] {
		self.split.nodes[split_id].headers.as_deref().unwrap_or(&[])
	}

	fn create_node(&mut self, split_id: usize) -> usize {
		let sn = self.split_node(split_id);
		let mut content_type = sn.content_type.clone();
		if content_type.is_none() && sn.root {
			content_type = Some("text/plain".into());
		}
		let is_multipart = content_type
			.as_deref()
			.is_some_and(|ct| ct.to_ascii_lowercase().starts_with("multipart/"));
		let mut node = MpNode {
			split: split_id,
			parent: None,
			children: Vec::new(),
			content_type: content_type.clone(),
			text: None,
			attachment: None,
			show_meta: false,
			writes: None,
			ended: false,
			text_content: None,
		};
		let mut disposition = None;
		let mut is_attachment = false;
		if !is_multipart {
			let ct = content_type.as_deref().unwrap_or("");
			let is_text_type = matches!(ct, "text/plain" | "text/html" | "message/delivery-status");
			let mut d = sn.disposition.clone();
			if d.as_deref()
				.is_some_and(|d| d != "attachment" && d != "inline")
			{
				d = Some("attachment".into());
			}
			let resolved = if d.is_none() && !is_text_type {
				"attachment".to_string()
			} else {
				d.unwrap_or_else(|| "inline".into())
			};
			is_attachment = !is_text_type || resolved != "inline";
			disposition = Some(resolved);
			node.writes = Some(Vec::new());
		}

		let id = self.nodes.len();
		let parent_split = sn.parent;
		self.nodes.push(node);
		match (self.tree, self.curnode) {
			(None, _) | (_, None) => {
				self.tree = Some(id);
				self.curnode = Some(id);
			}
			(Some(_), Some(cur)) => {
				let cur_parent = self.nodes[cur].parent;
				let parent = match cur_parent {
					None => Some(cur),
					Some(p) if Some(self.nodes[p].split) == parent_split => Some(p),
					Some(_) if Some(self.nodes[cur].split) == parent_split => Some(cur),
					Some(p) => {
						let mut ancestor = Some(p);
						let mut found = None;
						while let Some(a) = ancestor {
							if Some(self.nodes[a].split) == parent_split {
								found = Some(a);
								break;
							}
							ancestor = self.nodes[a].parent;
						}
						found
					}
				};
				if let Some(p) = parent {
					self.nodes[id].parent = Some(p);
					self.nodes[p].children.push(id);
				}
				self.curnode = Some(id);
			}
		}

		// `processChunk` for a `node`.
		if Some(id) == self.tree {
			self.root_split = Some(split_id);
		}
		let sn = self.split_node(split_id);
		if sn.content_type.as_deref() == Some("message/rfc822") && sn.message_node == Some(true) {
			return id;
		}
		let filename = sn.filename.clone();
		let in_message = sn
			.parent
			.is_some_and(|p| self.split.nodes[p].content_type.as_deref() == Some("message/rfc822"));
		if in_message {
			self.nodes[id].show_meta = true;
		}
		if is_attachment {
			let mut ct = content_type.unwrap_or_default();
			if ct == "application/octet-stream"
				&& let Some(filename) = filename.as_deref()
			{
				ct = detect_mime_type(filename).to_string();
			}
			let content_id = values(self.headers_of(split_id), "content-id")
				.filter(|v| !v.is_empty())
				.last();
			let cid = content_id.as_deref().map(|v| {
				let v = trim(v);
				let v = v.strip_prefix('<').unwrap_or(v);
				let v = v.strip_suffix('>').unwrap_or(v);
				trim(v).to_string()
			});
			let sn = self.split_node(split_id);
			self.attachments.push(MpAttachment {
				content_type: ct,
				disposition: sn.disposition.clone().filter(|d| !d.is_empty()),
				filename: filename.filter(|f| !f.is_empty()),
				content_id,
				cid,
				content: Vec::new(),
			});
			self.nodes[id].attachment = Some(self.attachments.len() - 1);
		} else if disposition.as_deref() == Some("inline") {
			let kind = match content_type.as_deref() {
				Some("text/plain") => Some(TextKind::Plain),
				Some("text/html") => Some(TextKind::Html),
				Some("message/delivery-status") => Some(TextKind::DeliveryStatus),
				_ => None,
			};
			match kind {
				Some(TextKind::Html) => self.has_html = true,
				Some(_) => self.has_text = true,
				None => {}
			}
			self.nodes[id].text = kind;
		}
		id
	}

	fn decoded(&self, node: &MpNode) -> Vec<u8> {
		let sn = self.split_node(node.split);
		let writes: Vec<&[u8]> = node
			.writes
			.as_deref()
			.unwrap_or(&[])
			.iter()
			.map(|r| &self.raw[r.clone()])
			.collect();
		match sn.encoding.as_str() {
			"base64" => base64_stream(&writes),
			"quoted-printable" => qp_decode(&writes.concat()),
			_ => writes.concat(),
		}
	}

	fn run(&mut self) {
		let events = std::mem::take(&mut self.split.events);
		for event in &events {
			match event {
				Event::Node(id) => {
					self.create_node(*id);
				}
				Event::Line {
					kind: LineKind::Body,
					value,
					..
				} => {
					if let Some(cur) = self.curnode
						&& !self.nodes[cur].ended
						&& let Some(writes) = self.nodes[cur].writes.as_mut()
					{
						writes.push(value.clone());
					}
				}
				Event::Line {
					kind: LineKind::Data,
					..
				} => {
					if let Some(cur) = self.curnode
						&& self.nodes[cur].writes.is_some()
					{
						self.nodes[cur].ended = true;
					}
				}
			}
		}
		self.split.events = events;

		for index in 0..self.nodes.len() {
			if self.nodes[index].text.is_some() {
				let bytes = self.decoded(&self.nodes[index]);
				let sn = self.split_node(self.nodes[index].split);
				let bytes = if sn.flowed {
					decode_flowed(&bytes, sn.del_sp)
				} else {
					bytes
				};
				let text = decode_text(&bytes, sn.charset.as_deref());
				self.nodes[index].text_content = Some(text);
			} else if let Some(attachment) = self.nodes[index].attachment {
				let content = self.decoded(&self.nodes[index]);
				self.attachments[attachment].content = content;
			}
		}
	}

	/// `getTextContent`: (text parts, html parts).
	fn text_content(&self) -> (Vec<String>, Vec<String>) {
		let mut text = Vec::new();
		let mut html = Vec::new();
		let Some(root) = self.tree else {
			return (text, html);
		};
		let mut stack = vec![(false, root)];
		while let Some((alternative, id)) = stack.pop() {
			let node = &self.nodes[id];
			if node.show_meta {
				self.push_meta(node, &mut text, &mut html);
			}
			if let (Some(kind), Some(content)) = (node.text, node.text_content.as_deref())
				&& !content.is_empty()
			{
				match kind {
					TextKind::Plain | TextKind::DeliveryStatus => {
						text.push(content.to_string());
						if !alternative && self.has_html {
							html.push(text_to_html(content, &self.options));
						}
					}
					TextKind::Html => {
						let is_root = Some(id) == self.tree;
						let mut failed_to_parse_html = false;
						if (!alternative && self.has_text) || (is_root && !self.has_text) {
							if self.options.skip_html_to_text {
								text.push(String::new());
							} else {
								match html_to_text(content) {
									Ok(converted) => text.push(converted),
									// mailparser also emitted "Failed to parse HTML", which
									// rejected `simpleParser`; the fallback text is kept
									// instead of failing the whole message.
									Err(_) => {
										text.push("Invalid HTML content".into());
										failed_to_parse_html = true;
									}
								}
							}
						}
						if !failed_to_parse_html {
							html.push(content.to_string());
						}
					}
				}
			}
			let alternative =
				alternative || node.content_type.as_deref() == Some("multipart/alternative");
			for child in node.children.iter().rev() {
				stack.push((alternative, *child));
			}
		}
		(text, html)
	}

	fn push_meta(&self, node: &MpNode, text: &mut Vec<String>, html: &mut Vec<String>) {
		let lines = self.headers_of(node.split);
		enum Meta {
			Addresses(Vec<Address>),
			Subject(String),
			Date(String),
		}
		let mut entries: Vec<(&str, Meta)> = Vec::new();
		for (label, key) in [
			("From", "from"),
			("Subject", "subject"),
			("Date", "date"),
			("To", "to"),
			("Cc", "cc"),
			("Bcc", "bcc"),
		] {
			let meta = match key {
				"subject" => values(lines, key)
					.map(|v| header::decode_words(&v))
					.filter(|v| !v.is_empty())
					.last()
					.map(Meta::Subject),
				"date" => values(lines, key)
					.last()
					.map(|v| Meta::Date(utc_string(&v))),
				_ => values(lines, key)
					.last()
					.map(|v| Meta::Addresses(addresses(&v))),
			};
			if let Some(meta) = meta {
				entries.push((label, meta));
			}
		}
		if self.has_html {
			let rows: Vec<String> = entries
				.iter()
				.map(|(label, meta)| {
					let value = match meta {
						Meta::Addresses(list) => addresses_html(list),
						Meta::Subject(s) => format!("<strong>{}</strong>", he_encode(s, false)),
						Meta::Date(d) => d.clone(),
					};
					format!(
						"<tr><td class=\"mp_head_key\">{}:</td><td class=\"mp_head_value\">{value}<td></tr>",
						he_encode(label, false)
					)
				})
				.collect();
			html.push(format!(
				"<table class=\"mp_head\">{}<table>",
				rows.join("\n")
			));
		}
		if self.has_text {
			let rows: Vec<String> = entries
				.iter()
				.map(|(label, meta)| {
					let value = match meta {
						Meta::Addresses(list) => addresses_text(list),
						Meta::Subject(s) => s.clone(),
						Meta::Date(d) => d.clone(),
					};
					format!("{label}: {value}")
				})
				.collect();
			text.push(format!("\n{}\n", rows.join("\n")));
		}
	}

	/// `updateImageLinks`: `cid:` references to image attachments become
	/// data URIs.
	fn inline_images(&self, html: String) -> String {
		static CID: LazyLock<Regex> = LazyLock::new(|| {
			Regex::new(&format!(r#"(?-u:\b)cid:([^'"{WS_CLASS}]{{1,256}})"#)).expect("valid regex")
		});
		static IMAGE: LazyLock<Regex> =
			LazyLock::new(|| Regex::new(r"(?i)^image/[A-Za-z0-9_]+$").expect("valid regex"));
		if !html.contains("cid:") {
			return html;
		}
		let find = |cid: &str| {
			self.attachments
				.iter()
				.find(|a| a.cid.as_deref() == Some(cid) && IMAGE.is_match(&a.content_type))
		};
		CID.replace_all(&html, |caps: &regex::Captures<'_>| {
			let cid = &caps[1];
			match find(cid) {
				Some(attachment) => format!(
					"data:{};base64,{}",
					attachment.content_type,
					base64::engine::general_purpose::STANDARD.encode(&attachment.content)
				),
				None => caps[0].to_string(),
			}
		})
		.into_owned()
	}
}

// ------------------------------------------------------ processHeaders --

/// One `processHeaders` value, before `content.ts`'s `headerValue` flattens
/// it.
#[derive(Debug, Clone)]
enum HeaderVal {
	Str(String),
	Date(chrono::DateTime<chrono::Utc>),
	/// `{ value, html, text }` of an address header.
	Addresses(Vec<Address>),
	/// `parseHeaderValue`'s `{ value, params }`.
	Structured(String),
	/// The merged `list-*` object.
	List,
}

/// Keys where mailparser keeps only the last value.
const SINGLE_KEYS: &[&str] = &[
	"message-id",
	"content-id",
	"from",
	"sender",
	"in-reply-to",
	"reply-to",
	"subject",
	"date",
	"content-disposition",
	"content-type",
	"content-transfer-encoding",
	"priority",
	"mime-version",
	"content-description",
	"precedence",
	"errors-to",
	"disposition-notification-to",
];

const ADDRESS_KEYS: &[&str] = &[
	"from",
	"to",
	"cc",
	"bcc",
	"sender",
	"reply-to",
	"delivered-to",
	"return-path",
	"disposition-notification-to",
];

/// `parseInt(value, 10)`: `None` for `NaN`.
fn parse_int(value: &str) -> Option<i64> {
	let s = value.trim_start_matches(is_ws);
	let (negative, digits) = match s.as_bytes().first() {
		Some(b'-') => (true, &s[1..]),
		Some(b'+') => (false, &s[1..]),
		_ => (false, s),
	};
	let end = digits
		.bytes()
		.position(|b| !b.is_ascii_digit())
		.unwrap_or(digits.len());
	if end == 0 {
		return None;
	}
	// Saturates where JS would lose precision; only the sign and 3 matter.
	let n = digits[..end].parse::<i64>().unwrap_or(i64::MAX);
	Some(if negative { -n } else { n })
}

/// `parsePriority`.
fn parse_priority(value: &str) -> &'static str {
	let value = value.to_lowercase();
	let value = trim(&value);
	if let Some(n) = parse_int(value) {
		return match n {
			3 => "normal",
			n if n > 3 => "low",
			_ => "high",
		};
	}
	match value {
		"non-urgent" | "low" => "low",
		"urgent" | "high" => "high",
		_ => "normal",
	}
}

/// `parseListHeader(key, value)` stores its value only when an entry has a
/// name or an address.
fn list_header_has_data(value: &str) -> bool {
	address::parse(value)
		.iter()
		.any(|a| !a.name.is_empty() || a.address.as_deref().is_some_and(|x| !x.is_empty()))
}

/// `new Date(value)`; an unparseable date is "now", as in mailparser.
fn js_date(value: &str) -> chrono::DateTime<chrono::Utc> {
	parse_date(value)
		.or_else(|| {
			chrono::NaiveDate::parse_from_str(trim(value), "%Y-%m-%d")
				.ok()
				.and_then(|d| d.and_hms_opt(0, 0, 0))
				.map(|d| d.and_utc())
		})
		.unwrap_or_else(chrono::Utc::now)
}

/// `processHeaders(lines)`: `(key, values)` in first-seen order, before the
/// single-value collapse.
fn process_headers(lines: &[HeaderLine]) -> Vec<(String, Vec<HeaderVal>)> {
	let mut headers: Vec<(String, Vec<HeaderVal>)> = Vec::new();
	for line in lines {
		let mut key = line.key.clone();
		let raw = binary_to_utf8(&header_value(&line.line));
		// `value` is falsy (`""`, `false`) when `None`.
		let mut value: Option<Vec<HeaderVal>> = match key.as_str() {
			"content-type" | "content-disposition" | "dkim-signature" => {
				let parsed = header::parse_header_value(&raw);
				let v = match parsed.value {
					Some(v) if !v.is_empty() => header::decode_words(&v),
					Some(v) => v,
					None => "false".into(),
				};
				Some(vec![HeaderVal::Structured(v)])
			}
			"date" => Some(vec![HeaderVal::Date(js_date(&raw))]),
			"subject" => Some(header::decode_words(&raw))
				.filter(|v| !v.is_empty())
				.map(|v| vec![HeaderVal::Str(v)]),
			"references" => Some(
				header::decode_words(&raw)
					.split(is_ws)
					.filter_map(ensure_message_id)
					.map(HeaderVal::Str)
					.collect(),
			),
			"message-id" | "in-reply-to" => {
				ensure_message_id(&header::decode_words(&raw)).map(|v| vec![HeaderVal::Str(v)])
			}
			"priority" | "x-priority" | "x-msmail-priority" | "importance" => {
				key = "priority".into();
				Some(vec![HeaderVal::Str(parse_priority(&raw).into())])
			}
			k if ADDRESS_KEYS.contains(&k) => Some(vec![HeaderVal::Addresses(addresses(&raw))]),
			_ => Some(raw.clone())
				.filter(|v| !v.is_empty())
				.map(|v| vec![HeaderVal::Str(v)]),
		};
		if key.starts_with("list-") {
			value = list_header_has_data(&raw).then(|| vec![HeaderVal::List]);
			key = "list".into();
		}
		let Some(value) = value else {
			continue;
		};
		match headers.iter_mut().find(|(k, _)| *k == key) {
			Some((_, existing)) => existing.extend(value),
			None => headers.push((key, value)),
		}
	}
	headers
}

/// One header after the collapse: a single value or an array.
enum Collapsed<'a> {
	One(&'a HeaderVal),
	Many(&'a [HeaderVal]),
}

fn collapse<'a>(key: &str, values: &'a [HeaderVal]) -> Collapsed<'a> {
	if key == "list" {
		return Collapsed::One(&HeaderVal::List);
	}
	match values {
		[.., last] if SINGLE_KEYS.contains(&key) => Collapsed::One(last),
		[only] => Collapsed::One(only),
		many => Collapsed::Many(many),
	}
}

/// `content.ts` `headerValue`.
fn flatten(value: &HeaderVal) -> String {
	match value {
		HeaderVal::Str(s) | HeaderVal::Structured(s) => s.clone(),
		HeaderVal::Date(d) => d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
		HeaderVal::Addresses(list) => addresses_text(list),
		HeaderVal::List => "[object Object]".into(),
	}
}

fn parsed_addresses(value: Option<Collapsed<'_>>) -> Vec<ParsedAddress> {
	let groups: Vec<&HeaderVal> = match value {
		None => Vec::new(),
		Some(Collapsed::One(v)) => vec![v],
		Some(Collapsed::Many(vs)) => vs.iter().collect(),
	};
	groups
		.into_iter()
		.flat_map(|v| match v {
			HeaderVal::Addresses(list) => list.as_slice(),
			_ => &[],
		})
		.map(|a| ParsedAddress {
			address: a.address.clone().unwrap_or_default(),
			name: a.name.clone(),
			is_group: a.address.is_none(),
		})
		.collect()
}

// --------------------------------------------------------- simpleParser --

/// `simpleParser(source, options)`.
pub fn simple_parser(source: &[u8], options: &ParseOptions) -> ParsedMail {
	let mut mail = Mail {
		options: *options,
		raw: source,
		split: split(source),
		nodes: Vec::new(),
		tree: None,
		curnode: None,
		root_split: None,
		attachments: Vec::new(),
		has_text: false,
		has_html: false,
	};
	mail.run();
	let (text_parts, html_parts) = mail.text_content();
	let text = (!text_parts.is_empty()).then(|| text_parts.join("\n"));
	let html = (!html_parts.is_empty()).then(|| html_parts.join("<br/>\n"));
	// `updateImageLinks` runs unless `keepCidLinks`; it is a no-op with
	// `skipImageLinks`.
	let html = match html {
		Some(html) if !options.keep_cid_links && !options.skip_image_links => {
			Some(mail.inline_images(html))
		}
		html => html,
	};

	let attachments = mail
		.attachments
		.iter()
		.map(|a| ParsedAttachment {
			filename: a.filename.clone(),
			content_type: a.content_type.clone(),
			content_disposition: a.disposition.clone(),
			content_id: a.content_id.clone(),
			cid: a.cid.clone(),
			checksum: hex::encode(Md5::digest(&a.content)),
			size: a.content.len(),
			content: a.content.clone(),
		})
		.collect();

	let mut parsed = ParsedMail {
		text,
		html,
		attachments,
		..ParsedMail::default()
	};
	let Some(root) = mail.root_split else {
		return parsed;
	};
	let processed = process_headers(mail.headers_of(root));
	let get = |key: &str| {
		processed
			.iter()
			.find(|(k, _)| k == key)
			.map(|(k, values)| collapse(k, values))
	};
	for (key, values) in &processed {
		let value = match collapse(key, values) {
			Collapsed::One(v) => flatten(v),
			Collapsed::Many(vs) => vs.iter().map(flatten).collect::<Vec<_>>().join(", "),
		};
		parsed.headers.insert(key.clone(), Value::String(value));
	}
	let single_str = |key: &str| match get(key) {
		Some(Collapsed::One(HeaderVal::Str(s))) => Some(s.clone()),
		_ => None,
	};
	parsed.subject = single_str("subject");
	parsed.message_id = single_str("message-id");
	parsed.in_reply_to = single_str("in-reply-to");
	parsed.references = match get("references") {
		Some(Collapsed::One(HeaderVal::Str(s))) => vec![s.clone()],
		Some(Collapsed::Many(vs)) => vs
			.iter()
			.filter_map(|v| match v {
				HeaderVal::Str(s) => Some(s.clone()),
				_ => None,
			})
			.collect(),
		_ => Vec::new(),
	};
	parsed.date = match get("date") {
		Some(Collapsed::One(HeaderVal::Date(d))) => Some(*d),
		_ => None,
	};
	parsed.from = parsed_addresses(get("from"));
	parsed.to = parsed_addresses(get("to"));
	parsed.cc = parsed_addresses(get("cc"));
	parsed.bcc = parsed_addresses(get("bcc"));
	parsed.reply_to = parsed_addresses(get("reply-to"));
	parsed
}

#[cfg(test)]
mod tests {
	use super::*;

	fn parse(raw: &str, options: ParseOptions) -> ParsedMail {
		simple_parser(raw.as_bytes(), &options)
	}

	#[test]
	fn top_level_headers_follow_mailparser() {
		let raw = "From: \"Ann\" <Ann@Example.com>\r\nTo: b@x.com, Group: c@x.com, d@x.com;\r\nTo: e@x.com\r\nSubject: =?utf-8?Q?Caf=C3=A9?=\r\nMessage-ID: abc@x\r\nIn-Reply-To: <p@x>\r\nReferences: <r1@x> r2@x\r\nDate: Tue, 01 Oct 2024 10:00:00 +0200\r\nX-Priority: 1 (Highest)\r\nX-Empty:\r\nX-Spam-Score: 2.5\r\n\r\nHello";
		let mail = parse(raw, ParseOptions::default());
		assert_eq!(mail.subject.as_deref(), Some("Café"));
		assert_eq!(mail.message_id.as_deref(), Some("<abc@x>"));
		assert_eq!(mail.in_reply_to.as_deref(), Some("<p@x>"));
		assert_eq!(mail.references, vec!["<r1@x>", "<r2@x>"]);
		assert_eq!(
			mail.date
				.map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
			Some("2024-10-01T08:00:00.000Z".into())
		);
		assert_eq!(mail.from[0].address, "Ann@Example.com");
		assert_eq!(mail.from[0].name, "Ann");
		let to: Vec<_> = mail
			.to
			.iter()
			.map(|a| (a.address.as_str(), a.is_group))
			.collect();
		assert_eq!(to, vec![("b@x.com", false), ("", true), ("e@x.com", false)]);
		assert_eq!(mail.text.as_deref(), Some("Hello"));
		assert_eq!(mail.html, None);

		let keys: Vec<&str> = mail.headers.keys().map(String::as_str).collect();
		assert_eq!(
			keys,
			vec![
				"from",
				"to",
				"subject",
				"message-id",
				"in-reply-to",
				"references",
				"date",
				"priority",
				"x-spam-score"
			]
		);
		assert_eq!(mail.headers["from"], "\"Ann\" <Ann@Example.com>");
		assert_eq!(mail.headers["references"], "<r1@x>, <r2@x>");
		assert_eq!(mail.headers["date"], "2024-10-01T08:00:00.000Z");
		assert_eq!(mail.headers["priority"], "high");
		assert_eq!(
			mail.headers["to"],
			"b@x.com, \"Group\": c@x.com, d@x.com;, e@x.com"
		);
	}

	#[test]
	fn content_type_and_list_headers_flatten_like_header_value() {
		let raw = "Content-Type: text/plain; charset=utf-8\r\nList-Unsubscribe: <mailto:u@x.com>\r\nReceived: a\r\nReceived: b\r\n\r\nx";
		let mail = parse(raw, ParseOptions::default());
		assert_eq!(mail.headers["content-type"], "text/plain");
		assert_eq!(mail.headers["list"], "[object Object]");
		assert_eq!(mail.headers["received"], "a, b");
	}

	#[test]
	fn attachments_carry_cid_checksum_and_bytes() {
		let raw = concat!(
			"Content-Type: multipart/related; boundary=b\r\n\r\n",
			"--b\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:img1\">\r\n",
			"--b\r\nContent-Type: image/png\r\nContent-ID: <img1>\r\nContent-Disposition: inline; filename=a.png\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n",
			"--b--\r\n"
		);
		let kept = parse(
			raw,
			ParseOptions {
				keep_cid_links: true,
				..ParseOptions::default()
			},
		);
		let a = &kept.attachments[0];
		assert_eq!(a.content, b"hello");
		assert_eq!(a.size, 5);
		assert_eq!(a.checksum, "5d41402abc4b2a76b9719d911017c592");
		assert_eq!(a.content_id.as_deref(), Some("<img1>"));
		assert_eq!(a.cid.as_deref(), Some("img1"));
		assert_eq!(a.filename.as_deref(), Some("a.png"));
		assert_eq!(a.content_disposition.as_deref(), Some("inline"));
		assert_eq!(a.content_type, "image/png");
		assert!(kept.html.as_deref().unwrap().contains("cid:img1"));

		let inlined = parse(raw, ParseOptions::default());
		assert!(
			inlined
				.html
				.as_deref()
				.unwrap()
				.contains("data:image/png;base64,aGVsbG8=")
		);
		let skipped = parse(
			raw,
			ParseOptions {
				skip_image_links: true,
				..ParseOptions::default()
			},
		);
		assert!(skipped.html.as_deref().unwrap().contains("cid:img1"));
	}

	#[test]
	fn html_only_mail_gets_text_unless_skipped() {
		let raw = "Content-Type: text/html\r\n\r\n<p>Hi <b>there</b></p>";
		let mail = parse(raw, ParseOptions::default());
		assert_eq!(mail.text.as_deref(), Some("Hi there"));
		let skipped = parse(
			raw,
			ParseOptions {
				skip_html_to_text: true,
				..ParseOptions::default()
			},
		);
		assert_eq!(skipped.text.as_deref(), Some(""));
	}

	#[test]
	fn header_only_blocks_parse_without_a_body() {
		let mail = parse(
			"subject: Hi\r\nfrom: a@x.com\r\n\r\n",
			ParseOptions {
				skip_html_to_text: true,
				skip_text_to_html: true,
				skip_image_links: true,
				skip_text_links: true,
				keep_cid_links: false,
			},
		);
		assert_eq!(mail.subject.as_deref(), Some("Hi"));
		assert_eq!(mail.text, None);
	}

	#[test]
	fn priority_values() {
		assert_eq!(parse_priority("5 (Lowest)"), "low");
		assert_eq!(parse_priority("3"), "normal");
		assert_eq!(parse_priority("urgent"), "high");
		assert_eq!(parse_priority("whatever"), "normal");
	}
}
