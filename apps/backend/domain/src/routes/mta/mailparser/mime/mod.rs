//! `parse-mime.ts`: the replacement for mailparser's `simpleParser`, plus
//! the header extraction the analyzers use.
//!
//! The message is split as mailsplit split it (`splitter`), the parts are
//! decoded as mailparser decoded them (`content`), and the text and HTML
//! bodies are assembled with mailparser's rules: alternatives kept apart,
//! HTML-only messages converted with html-to-text, mixed text and HTML
//! siblings cross-converted, `cid:` images inlined as data URIs. Header
//! values keep the TS quirks (Latin-1 raw lines, first non-empty value).
//!
//! Everything here runs on anonymous input: the splitter caps nodes and
//! header size, the HTML walk is iterative with mailparser's depth limit,
//! and every scan is linear.

pub mod address;
pub mod content;
pub mod header;
pub mod splitter;

use std::{ops::Range, sync::LazyLock};

use base64::Engine;
use regex::Regex;

use self::{
	address::{Address, decode_addresses},
	content::{base64_stream, decode_flowed, decode_text, qp_decode},
	header::{HeaderLine, header_value},
	splitter::{Event, LineKind, Split, SplitNode, detect_mime_type, split},
};
use super::{
	html::{entities::he_encode, html_to_text},
	js::{WS_CLASS, binary_to_utf8, is_word, is_ws, parse_float, trim},
};

#[derive(Debug, Clone, Default)]
pub struct Sender {
	pub address: String,
	pub name: String,
	pub domain: String,
}

#[derive(Debug, Clone, Default)]
pub struct Recipient {
	pub address: String,
	pub name: String,
}

#[derive(Debug, Clone)]
pub struct Attachment {
	pub content_type: String,
	pub size: usize,
}

/// `ParsedEmailData`.
#[derive(Debug, Clone, Default)]
pub struct ParsedEmail {
	pub from: Sender,
	pub to: Recipient,
	pub subject: String,
	pub message_id: Option<String>,
	pub text: String,
	pub html: String,
	/// First non-empty value per lowercase header name, in JS key order.
	pub headers: Vec<(String, String)>,
	pub received_headers: Vec<String>,
	pub connecting_ip: Option<String>,
	pub helo_domain: Option<String>,
	pub return_path: Option<String>,
	pub dkim_signatures: Vec<String>,
	pub rspamd_score: Option<f64>,
	pub rspamd_action: Option<String>,
	pub rspamd_symbols: Vec<String>,
	pub attachments: Vec<Attachment>,
}

impl ParsedEmail {
	/// `email.headers[key] || ""`.
	pub fn header(&self, key: &str) -> &str {
		self.headers
			.iter()
			.find(|(k, _)| k == key)
			.map_or("", |(_, v)| v.as_str())
	}
}

/// Why parsing failed; the message is what the TS stored as the session
/// error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub &'static str);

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

/// mailparser `textToHtml`.
fn text_to_html(text: &str) -> String {
	let links = find_links(text);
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
			let cid = values(self.headers_of(split_id), "content-id")
				.filter(|v| !v.is_empty())
				.last()
				.map(|v| {
					let v = trim(&v);
					let v = v.strip_prefix('<').unwrap_or(v);
					let v = v.strip_suffix('>').unwrap_or(v);
					trim(v).to_string()
				});
			self.attachments.push(MpAttachment {
				content_type: ct,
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
	fn text_content(&self) -> Result<(Vec<String>, Vec<String>), ParseError> {
		let mut text = Vec::new();
		let mut html = Vec::new();
		let Some(root) = self.tree else {
			return Ok((text, html));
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
							html.push(text_to_html(content));
						}
					}
					TextKind::Html => {
						let is_root = Some(id) == self.tree;
						if (!alternative && self.has_text) || (is_root && !self.has_text) {
							text.push(
								html_to_text(content)
									.map_err(|_| ParseError("Failed to parse HTML"))?,
							);
						}
						html.push(content.to_string());
					}
				}
			}
			let alternative =
				alternative || node.content_type.as_deref() == Some("multipart/alternative");
			for child in node.children.iter().rev() {
				stack.push((alternative, *child));
			}
		}
		Ok((text, html))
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
	///
	/// V8 caps a string at `(1 << 29) - 24` UTF-16 units, so in the TS a
	/// message whose inlined HTML outgrew that made `replace` throw
	/// `RangeError: Invalid string length` and `simpleParser` reject. The
	/// same cap is kept here (counted while building, before allocating), so
	/// a small message with many `cid:` references to a large image cannot
	/// grow into gigabytes and abort the process.
	fn inline_images(&self, html: String) -> Result<String, ParseError> {
		self.inline_images_within(html, V8_MAX_STRING_LENGTH)
	}

	/// [`Self::inline_images`] with the cap given, for tests.
	fn inline_images_within(&self, html: String, max_len16: usize) -> Result<String, ParseError> {
		static CID: LazyLock<Regex> = LazyLock::new(|| {
			Regex::new(&format!(r#"(?-u:\b)cid:([^'"{WS_CLASS}]{{1,256}})"#)).expect("valid regex")
		});
		static IMAGE: LazyLock<Regex> =
			LazyLock::new(|| Regex::new(r"(?i)^image/[A-Za-z0-9_]+$").expect("valid regex"));
		if !html.contains("cid:") {
			return Ok(html);
		}
		let find = |cid: &str| {
			self.attachments
				.iter()
				.find(|a| a.cid.as_deref() == Some(cid) && IMAGE.is_match(&a.content_type))
		};
		let utf16 = |s: &str| s.chars().map(char::len_utf16).sum::<usize>();
		let too_long = ParseError("Invalid string length");
		let mut out = String::new();
		let mut out_len16 = 0usize;
		let mut last = 0usize;
		for caps in CID.captures_iter(&html) {
			let whole = caps.get(0).expect("group 0");
			let before = &html[last..whole.start()];
			out_len16 += utf16(before);
			if out_len16 > max_len16 {
				return Err(too_long);
			}
			out.push_str(before);
			match find(&caps[1]) {
				Some(attachment) => {
					// `data:<type>;base64,` plus the base64 text, all ASCII.
					let added = 5
						+ utf16(&attachment.content_type)
						+ 8
						+ attachment.content.len().div_ceil(3) * 4;
					out_len16 += added;
					if out_len16 > max_len16 {
						return Err(too_long);
					}
					out.push_str("data:");
					out.push_str(&attachment.content_type);
					out.push_str(";base64,");
					base64::engine::general_purpose::STANDARD
						.encode_string(&attachment.content, &mut out);
				}
				None => {
					out_len16 += utf16(whole.as_str());
					if out_len16 > max_len16 {
						return Err(too_long);
					}
					out.push_str(whole.as_str());
				}
			}
			last = whole.end();
		}
		let rest = &html[last..];
		out_len16 += utf16(rest);
		if out_len16 > max_len16 {
			return Err(too_long);
		}
		out.push_str(rest);
		Ok(out)
	}
}

/// V8's `String::kMaxLength` on 64-bit: `(1 << 29) - 24` UTF-16 units.
pub(crate) const V8_MAX_STRING_LENGTH: usize = (1 << 29) - 24;

// ------------------------------------------------------------ parse-mime --

/// Object.prototype members: `!record[key]` is false for them, so the TS
/// record never stored these header names.
const PROTOTYPE_KEYS: &[&str] = &[
	"__proto__",
	"constructor",
	"hasOwnProperty",
	"isPrototypeOf",
	"propertyIsEnumerable",
	"toLocaleString",
	"toString",
	"valueOf",
	"__defineGetter__",
	"__defineSetter__",
	"__lookupGetter__",
	"__lookupSetter__",
];

/// Canonical array-index keys come first in a JS object, ascending.
fn array_index(key: &str) -> Option<u32> {
	if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
		return None;
	}
	key.parse::<u32>().ok().filter(|n| *n < u32::MAX)
}

/// `hl.line.replace(/^[^:]+:\s*/i, "").trim()`.
fn raw_value(line: &str) -> String {
	match line.find(':') {
		Some(colon) if colon > 0 => trim(&line[colon + 1..]).to_string(),
		_ => trim(line).to_string(),
	}
}

fn is_ip_char(c: char) -> bool {
	c.is_ascii_hexdigit() || c == ':' || c == '.'
}

/// `\[(?:IPv6:)?([0-9a-fA-F:.]+)\]` at `start` (a `[`).
fn bracketed_ip(chars: &[char], start: usize) -> Option<String> {
	let try_from = |from: usize| -> Option<String> {
		let mut end = from;
		while end < chars.len() && is_ip_char(chars[end]) {
			end += 1;
		}
		(end > from && chars.get(end) == Some(&']')).then(|| chars[from..end].iter().collect())
	};
	let prefix: String = chars
		.get(start + 1..start + 6)
		.map(|s| s.iter().collect())
		.unwrap_or_default();
	if prefix == "IPv6:"
		&& let Some(ip) = try_from(start + 6)
	{
		return Some(ip);
	}
	try_from(start + 1)
}

/// `\b(?<!\.)(\d{1,3}(?:\.\d{1,3}){3})(?!\.)\b` at `start`.
fn dotted_quad(chars: &[char], start: usize) -> Option<String> {
	let before = start.checked_sub(1).map(|i| chars[i]);
	if is_word(before) || before == Some('.') || !chars.get(start).is_some_and(char::is_ascii_digit)
	{
		return None;
	}
	// Backtracking over the four groups (at most 81 combinations).
	fn groups(chars: &[char], pos: usize, group: usize) -> Option<usize> {
		if group == 4 {
			let next = chars.get(pos).copied();
			return (next != Some('.') && !is_word(next)).then_some(pos);
		}
		let mut pos = pos;
		if group > 0 {
			if chars.get(pos) != Some(&'.') {
				return None;
			}
			pos += 1;
		}
		let mut digits = 0;
		while digits < 3 && chars.get(pos + digits).is_some_and(char::is_ascii_digit) {
			digits += 1;
		}
		for take in (1..=digits).rev() {
			if let Some(end) = groups(chars, pos + take, group + 1) {
				return Some(end);
			}
		}
		None
	}
	let end = groups(chars, start, 0)?;
	Some(chars[start..end].iter().collect())
}

/// The first IP the TS regex finds in a Received header.
fn first_ip(header: &str, ipv4_too: bool) -> Option<String> {
	let chars: Vec<char> = header.chars().collect();
	for i in 0..chars.len() {
		if chars[i] == '['
			&& let Some(ip) = bracketed_ip(&chars, i)
		{
			return Some(ip);
		}
		if ipv4_too && let Some(ip) = dotted_quad(&chars, i) {
			return Some(ip);
		}
	}
	None
}

/// `^from\s+([^\s(]+)` (case-insensitive).
fn helo_of(header: &str) -> Option<String> {
	header.get(..4).filter(|p| p.eq_ignore_ascii_case("from"))?;
	let after = &header[4..];
	let trimmed = after.trim_start_matches(is_ws);
	if trimmed.len() == after.len() {
		return None;
	}
	let helo: String = trimmed
		.chars()
		.take_while(|c| !is_ws(*c) && *c != '(')
		.collect();
	(!helo.is_empty()).then(|| trim(&helo).to_string())
}

/// `extractConnectingIp`.
fn connecting_ip(received: &[String]) -> (Option<String>, Option<String>) {
	for header in received {
		if let Some(ip) = first_ip(header, true)
			&& !ip.starts_with("127.")
			&& ip != "::1"
		{
			return (Some(ip), helo_of(header));
		}
	}
	match received.first() {
		Some(header) => (first_ip(header, false), helo_of(header)),
		None => (None, None),
	}
}

/// `parseMime(rawMime)`.
pub fn parse_mime(raw: &str) -> Result<ParsedEmail, ParseError> {
	let bytes = raw.as_bytes();
	let mut mail = Mail {
		raw: bytes,
		split: split(bytes),
		nodes: Vec::new(),
		tree: None,
		curnode: None,
		root_split: None,
		attachments: Vec::new(),
		has_text: false,
		has_html: false,
	};
	mail.run();
	let (text_parts, html_parts) = mail.text_content()?;
	let text = text_parts.join("\n");
	let html = if html_parts.is_empty() {
		String::new()
	} else {
		mail.inline_images(html_parts.join("<br/>\n"))?
	};

	let mut email = ParsedEmail {
		text,
		html,
		attachments: mail
			.attachments
			.iter()
			.map(|a| Attachment {
				content_type: a.content_type.clone(),
				size: a.content.len(),
			})
			.collect(),
		..ParsedEmail::default()
	};

	let Some(root) = mail.root_split else {
		return Ok(email);
	};
	let lines = mail.headers_of(root).to_vec();

	// The headers record, received and DKIM lists.
	let mut record: Vec<(String, String)> = Vec::new();
	for line in &lines {
		let key = line.key.to_lowercase();
		let value = raw_value(&line.line);
		if key == "received" {
			email.received_headers.push(value.clone());
		} else if key == "dkim-signature" {
			email.dkim_signatures.push(value.clone());
		}
		if PROTOTYPE_KEYS.contains(&key.as_str()) {
			continue;
		}
		match record.iter_mut().find(|(k, _)| *k == key) {
			Some(slot) if slot.1.is_empty() => slot.1 = value,
			Some(_) => {}
			None => record.push((key, value)),
		}
	}
	let (mut indexed, named): (Vec<_>, Vec<_>) = record
		.into_iter()
		.partition(|(k, _)| array_index(k).is_some());
	indexed.sort_by_key(|(k, _)| array_index(k));
	indexed.extend(named);
	email.headers = indexed;

	// Return-Path: `<…>` or the whole value.
	let return_path = email.header("return-path").to_string();
	let inner = return_path
		.find('<')
		.and_then(|open| {
			let rest = &return_path[open + 1..];
			let close = rest.find('>')?;
			(close > 0).then(|| rest[..close].to_string())
		})
		.unwrap_or(return_path);
	email.return_path = Some(trim(&inner).to_string()).filter(|r| !r.is_empty());

	// From: the last From header; To: the first To header.
	if let Some(from) = values(&lines, "from").last() {
		let first = addresses(&from).into_iter().next().unwrap_or_default();
		email.from.address = first.address.unwrap_or_default();
		email.from.name = first.name;
	}
	email.from.domain = if email.from.address.contains('@') {
		email
			.from
			.address
			.split('@')
			.nth(1)
			.unwrap_or_default()
			.to_lowercase()
	} else {
		String::new()
	};
	if let Some(to) = values(&lines, "to").next() {
		let first = addresses(&to).into_iter().next().unwrap_or_default();
		email.to.address = first.address.unwrap_or_default();
		email.to.name = first.name;
	}
	email.subject = values(&lines, "subject")
		.map(|v| header::decode_words(&v))
		.filter(|v| !v.is_empty())
		.last()
		.unwrap_or_default();
	email.message_id = values(&lines, "message-id")
		.filter_map(|v| ensure_message_id(&header::decode_words(&v)))
		.last();

	let (ip, helo) = connecting_ip(&email.received_headers);
	email.connecting_ip = ip;
	email.helo_domain = helo;

	let score = email.header("x-spam-score");
	email.rspamd_score = if score.is_empty() {
		None
	} else {
		Some(parse_float(score)).filter(|s| !s.is_nan())
	};
	email.rspamd_action = Some(email.header("x-spam-action").to_string()).filter(|a| !a.is_empty());
	let status = email.header("x-spam-status");
	// `tests=([^\s]+)`: the first occurrence with at least one character.
	email.rspamd_symbols = status
		.match_indices("tests=")
		.map(|(at, _)| {
			status[at + 6..]
				.chars()
				.take_while(|c| !is_ws(*c))
				.collect::<String>()
		})
		.find(|tests| !tests.is_empty())
		.map(|tests| {
			tests
				.split(',')
				.map(|s| trim(s).to_string())
				.filter(|s| !s.is_empty())
				.collect()
		})
		.unwrap_or_default();
	Ok(email)
}

#[cfg(test)]
mod inline_cap_tests {
	use super::*;

	const RAW: &str = "From: a@example.com\r\nTo: b@example.com\r\nSubject: cid\r\nMIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<img src=\"cid:a\"><img src=\"cid:a\"><img src=\"cid:a\">\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <a>\r\nContent-Transfer-Encoding: base64\r\n\r\nAAAAAAAAAAAA\r\n--b--\r\n";

	fn html_and_mail(raw: &str, max_len16: usize) -> Result<String, ParseError> {
		let bytes = raw.as_bytes();
		let mut mail = Mail {
			raw: bytes,
			split: split(bytes),
			nodes: Vec::new(),
			tree: None,
			curnode: None,
			root_split: None,
			attachments: Vec::new(),
			has_text: false,
			has_html: false,
		};
		mail.run();
		let (_, html_parts) = mail.text_content()?;
		mail.inline_images_within(html_parts.join("<br/>\n"), max_len16)
	}

	#[test]
	fn cid_references_are_inlined_under_the_cap() {
		let parsed = parse_mime(RAW).unwrap();
		assert_eq!(
			parsed
				.html
				.matches("data:image/png;base64,AAAAAAAAAAAA")
				.count(),
			3
		);
		assert!(!parsed.html.contains("cid:a"));
	}

	#[test]
	fn inlined_html_over_the_cap_fails_like_a_v8_range_error() {
		let html = html_and_mail(RAW, 1 << 20).unwrap();
		let len = html.len();
		// The exact length still fits; one unit less does not.
		assert_eq!(html_and_mail(RAW, len).unwrap(), html);
		assert_eq!(
			html_and_mail(RAW, len - 1).unwrap_err(),
			ParseError("Invalid string length")
		);
		assert!(len > 3 * "data:image/png;base64,AAAAAAAAAAAA".len());
		// Fails part way, before the later images are appended.
		assert!(html_and_mail(RAW, 40).is_err());
	}
}
