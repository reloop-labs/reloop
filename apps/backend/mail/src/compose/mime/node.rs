//! nodemailer 6.9.7 `lib/mime-node` (`MimeNode`): one node of the MIME
//! tree, its headers (normalized keys, address/ID/date encoding, folding at
//! 76) and its body (7bit, quoted-printable or base64). Files and URLs are
//! never read: content is always inline (`disableFileAccess`,
//! `disableUrlAccess`).

use std::sync::Arc;

use super::funcs::{
	base64_encode, base64_wrap, build_header_value, encode_word, encode_words, fold_lines,
	has_longer_lines, is_plain_text, parse_header_value, punycode_to_ascii, qp_encode, qp_wrap,
	text_encoding,
};
use crate::{
	addressparser::{Address, addressparser},
	js::{is_js_whitespace, js_trim},
};

/// A header value: a string, or a list (address headers given an array).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderValue {
	Str(String),
	List(Vec<String>),
}

impl HeaderValue {
	/// `(value || '').toString()`: arrays join with `,`.
	fn to_js_string(&self) -> String {
		match self {
			Self::Str(s) => s.clone(),
			Self::List(items) => items.join(","),
		}
	}
}

/// A node's body (shared, not copied, between the trees built from it).
pub use crate::compose::attachments::AttachmentContent as Content;

/// What every node of one tree shares (the root's fields).
#[derive(Debug, Clone)]
pub struct Root {
	/// `crypto.randomBytes(8).toString('hex')`.
	pub base_boundary: String,
	pub boundary_prefix: String,
	pub keep_bcc: bool,
	/// `new Date()` when the root was created.
	pub date: chrono::DateTime<chrono::Utc>,
	/// `nodeCounter`.
	pub counter: usize,
}

impl Root {
	pub fn new(keep_bcc: bool) -> Self {
		Self {
			base_boundary: hex::encode(rand::random::<[u8; 8]>()),
			boundary_prefix: "--_NmP".into(),
			keep_bcc,
			date: chrono::Utc::now(),
			counter: 0,
		}
	}
}

#[derive(Debug, Clone)]
pub struct MimeNode {
	node_id: usize,
	is_root: bool,
	pub filename: Option<String>,
	headers: Vec<(String, HeaderValue)>,
	content: Option<Arc<Content>>,
	is_plain_text: bool,
	has_long_lines: bool,
	pub children: Vec<MimeNode>,
	multipart: bool,
	boundary: Option<String>,
}

/// `_normalizeHeaderKey`: Camel-Case, except `MIME`, `DKIM`, `ARC`, `BIMI`
/// and `-SPF`, `-FBL`, `-ID`, `-MD5` endings in capitals.
pub fn normalize_header_key(key: &str) -> String {
	let key = key.replace("\r\n", " ").replace(['\n', '\r'], " ");
	let key = js_trim(&key).to_lowercase();
	if key == "x-smtpapi" {
		return "X-SMTPAPI".into();
	}
	let chars: Vec<char> = key.chars().collect();
	let mut out = String::with_capacity(key.len());
	let mut i = 0;
	// At position 0: `^(MIME|DKIM|ARC|BIMI)\b`, else `^[a-z]`.
	let word_at_start = ["mime", "dkim", "arc", "bimi"].into_iter().find(|w| {
		key.starts_with(w)
			&& !chars
				.get(w.len())
				.is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
	});
	if let Some(word) = word_at_start {
		out.push_str(&word.to_ascii_uppercase());
		i = word.len();
	} else if chars.first().is_some_and(char::is_ascii_lowercase) {
		out.push(chars[0].to_ascii_uppercase());
		i = 1;
	}
	while i < chars.len() {
		if chars[i] == '-' {
			let rest: String = chars[i + 1..].iter().collect();
			if matches!(rest.as_str(), "spf" | "fbl" | "id" | "md5") {
				out.push('-');
				out.push_str(&rest.to_ascii_uppercase());
				break;
			}
			if chars.get(i + 1).is_some_and(char::is_ascii_lowercase) {
				out.push('-');
				out.push(chars[i + 1].to_ascii_uppercase());
				i += 2;
				continue;
			}
		}
		out.push(chars[i]);
		i += 1;
	}
	if out.eq_ignore_ascii_case("Content-Features") {
		return "Content-features".into();
	}
	out
}

/// `.replace(/\r?\n|\r/g, ' ')`.
fn no_newlines(value: &str) -> String {
	value.replace("\r\n", " ").replace(['\n', '\r'], " ")
}

impl MimeNode {
	/// `new MimeNode(contentType, { filename })`, numbered by its root.
	pub fn new(
		root: &mut Root,
		content_type: Option<&str>,
		filename: Option<&str>,
		is_root: bool,
	) -> Self {
		root.counter += 1;
		let mut node = Self {
			node_id: root.counter,
			is_root,
			filename: None,
			headers: Vec::new(),
			content: None,
			is_plain_text: false,
			has_long_lines: false,
			children: Vec::new(),
			multipart: false,
			boundary: None,
		};
		let mut content_type = content_type.map(str::to_string);
		if let Some(filename) = filename.filter(|f| !f.is_empty()) {
			node.filename = Some(filename.to_string());
			if content_type.as_deref().is_none_or(str::is_empty) {
				let ext = filename.rsplit('.').next().unwrap_or("");
				content_type = Some(super::funcs::detect_mime_type(ext));
			}
		}
		if let Some(content_type) = content_type.filter(|c| !c.is_empty()) {
			node.set_header("Content-Type", HeaderValue::Str(content_type));
		}
		node
	}

	/// `setHeader`: replaces the first header with this key (dropping later
	/// ones), or appends it.
	pub fn set_header(&mut self, key: &str, value: HeaderValue) {
		let key = normalize_header_key(key);
		let mut added = false;
		self.headers.retain_mut(|(k, v)| {
			if *k != key {
				return true;
			}
			if added {
				return false;
			}
			*v = value.clone();
			added = true;
			true
		});
		if !added {
			self.headers.push((key, value));
		}
	}

	/// `addHeader`: always appends.
	pub fn add_header(&mut self, key: &str, value: HeaderValue) {
		self.headers.push((normalize_header_key(key), value));
	}

	pub fn get_header(&self, key: &str) -> Option<&HeaderValue> {
		let key = normalize_header_key(key);
		self.headers.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
	}

	fn header_string(&self, key: &str) -> String {
		self.get_header(key)
			.map(HeaderValue::to_js_string)
			.unwrap_or_default()
	}

	/// `setContent`.
	pub fn set_content(&mut self, content: Arc<Content>) {
		if let Content::Text(text) = &*content {
			self.is_plain_text = is_plain_text(text, false);
			// Lines longer than 76 symbols/bytes rule out 7bit.
			self.has_long_lines = self.is_plain_text && has_longer_lines(text, 76);
		}
		self.content = Some(content);
	}

	/// `getTransferEncoding`: `None` for `false`/`""`.
	fn transfer_encoding(&self) -> Option<String> {
		let content_type = js_trim(&self.header_string("Content-Type")).to_lowercase();
		let content = self.content.as_ref().filter(|c| c.truthy())?;
		let mut encoding = js_trim(&self.header_string("Content-Transfer-Encoding")).to_lowercase();
		if encoding.is_empty() || !matches!(encoding.as_str(), "base64" | "quoted-printable") {
			if content_type.starts_with("text/") {
				// If there are no special symbols, no need to modify the text.
				encoding = if self.is_plain_text && !self.has_long_lines {
					"7bit".into()
				} else {
					let text = String::from_utf8_lossy(content.bytes());
					if text_encoding(&text) == 'Q' {
						"quoted-printable".into()
					} else {
						"base64".into()
					}
				};
			} else if !content_type.starts_with("multipart/")
				&& !content_type.starts_with("message/")
				&& encoding.is_empty()
			{
				encoding = "base64".into();
			}
		}
		(!encoding.is_empty()).then_some(encoding)
	}

	/// `_handleContentType`.
	fn handle_content_type(&mut self, root: &Root, structured: &mut super::funcs::Structured) {
		let content_type = js_trim(&structured.value).to_lowercase();
		self.multipart = content_type.starts_with("multipart/");
		if self.multipart {
			let boundary = structured
				.get("boundary")
				.filter(|b| !b.is_empty())
				.map(str::to_string)
				.or_else(|| self.boundary.clone())
				.unwrap_or_else(|| {
					format!(
						"{}-{}-Part_{}",
						root.boundary_prefix, root.base_boundary, self.node_id
					)
				});
			structured.set("boundary", boundary.clone());
			self.boundary = Some(boundary);
		} else {
			self.boundary = None;
		}
	}

	/// `messageId()`: the Message-ID header, generated when missing.
	pub fn message_id(&mut self) -> String {
		if let Some(value) = self.get_header("Message-ID").map(HeaderValue::to_js_string)
			&& !value.is_empty()
		{
			return value;
		}
		let id = self.generate_message_id();
		self.set_header("Message-ID", HeaderValue::Str(id.clone()));
		id
	}

	/// `_generateMessageId`: a UUID-like random id at the From domain.
	fn generate_message_id(&self) -> String {
		let from = self
			.headers
			.iter()
			.find(|(k, _)| k == "From")
			.and_then(|(_, v)| {
				parse_addresses(v).into_iter().find_map(|a| match a {
					Address::Mailbox { address, .. } if !address.is_empty() => {
						Some(normalize_address(&address))
					}
					_ => None,
				})
			})
			.unwrap_or_else(|| "localhost".into());
		let domain = from.rsplit('@').next().unwrap_or("localhost").to_string();
		format!(
			"<{}-{}-{}-{}-{}@{domain}>",
			hex::encode(rand::random::<[u8; 4]>()),
			hex::encode(rand::random::<[u8; 2]>()),
			hex::encode(rand::random::<[u8; 2]>()),
			hex::encode(rand::random::<[u8; 2]>()),
			hex::encode(rand::random::<[u8; 6]>()),
		)
	}

	/// `buildHeaders`.
	fn build_headers(&mut self, root: &Root) -> String {
		if let Some(encoding) = self.transfer_encoding() {
			self.set_header("Content-Transfer-Encoding", HeaderValue::Str(encoding));
		}
		if self.filename.is_some() && self.get_header("Content-Disposition").is_none() {
			self.set_header("Content-Disposition", HeaderValue::Str("attachment".into()));
		}
		// Mandatory header fields on the root.
		if self.is_root {
			if self.get_header("Date").is_none() {
				let date = root.date.format("%a, %d %b %Y %H:%M:%S +0000").to_string();
				self.set_header("Date", HeaderValue::Str(date));
			}
			self.message_id();
			if self.get_header("MIME-Version").is_none() {
				self.set_header("MIME-Version", HeaderValue::Str("1.0".into()));
			}
		}

		let mut lines = Vec::with_capacity(self.headers.len());
		let headers = self.headers.clone();
		for (key, value) in headers {
			let mut value = value;
			match key.as_str() {
				"Content-Disposition" => {
					let mut structured = parse_header_value(&value.to_js_string());
					if let Some(filename) = &self.filename {
						structured.set("filename", filename.clone());
					}
					value = HeaderValue::Str(build_header_value(&structured));
				}
				"Content-Type" => {
					let mut structured = parse_header_value(&value.to_js_string());
					self.handle_content_type(root, &mut structured);
					let is_text_plain =
						structured
							.value
							.strip_prefix("text/plain")
							.is_some_and(|rest| {
								!rest
									.chars()
									.next()
									.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
							});
					if is_text_plain
						&& let Some(Content::Text(text)) = self.content.as_deref()
						&& text.chars().any(|c| c as u32 >= 0x80)
					{
						structured.set("charset", "utf-8".into());
					}
					let mut built = build_header_value(&structured);
					if let Some(filename) = &self.filename {
						// For non-compliant clients like QQ webmail: a raw
						// `name=` parameter, quoted if needed.
						let mut param = encode_words(filename, text_encoding(filename), 52);
						if param != *filename || name_needs_quotes(&param) {
							param = format!("\"{param}\"");
						}
						built.push_str("; name=");
						built.push_str(&param);
					}
					value = HeaderValue::Str(built);
				}
				"Bcc" if !root.keep_bcc => continue,
				_ => {}
			}
			let value = encode_header_value(&key, &value);
			// skip empty lines
			if js_trim(&value).is_empty() {
				continue;
			}
			lines.push(fold_lines(&format!("{key}: {value}"), 76));
		}
		lines.join("\r\n")
	}

	/// `stream`: headers, a blank line, the encoded body, then the child
	/// parts between boundaries.
	pub fn write(&mut self, root: &Root, out: &mut String) {
		let encoding = self.transfer_encoding();
		out.push_str(&self.build_headers(root));
		out.push_str("\r\n\r\n");
		if let Some(content) = self.content.as_ref().filter(|c| c.truthy()) {
			match encoding.as_deref() {
				Some("base64") => out.push_str(&base64_wrap(&base64_encode(content.bytes()), 76)),
				Some("quoted-printable") => out.push_str(&qp_wrap(&qp_encode(content.bytes()), 76)),
				_ => out.push_str(&String::from_utf8_lossy(content.bytes())),
			}
		}
		if self.multipart {
			let boundary = self.boundary.clone().unwrap_or_default();
			for (i, child) in self.children.iter_mut().enumerate() {
				if i > 0 {
					out.push_str("\r\n");
				}
				out.push_str("--");
				out.push_str(&boundary);
				out.push_str("\r\n");
				child.write(root, out);
			}
			out.push_str("\r\n--");
			out.push_str(&boundary);
			out.push_str("--\r\n");
		}
	}

	/// `build()`: the whole message, ending in a newline (`LastNewline`).
	pub fn build(mut self, root: &Root) -> String {
		let mut out = String::new();
		self.write(root, &mut out);
		if out.ends_with('\n') {
		} else if out.ends_with('\r') {
			out.push('\n');
		} else {
			out.push_str("\r\n");
		}
		out
	}
}

/// `/[\s'"\\;:/=(),<>@[\]?]|^-/`.
fn name_needs_quotes(value: &str) -> bool {
	value.starts_with('-')
		|| value.chars().any(|c| {
			is_js_whitespace(c)
				|| matches!(
					c,
					'\'' | '"'
						| '\\'
						| ';'
						| ':'
						| '/'
						| '='
						| '('
						| ')'
						| ','
						| '<'
						| '>'
						| '@'
						| '['
						| ']'
						| '?'
				)
		})
}

/// `_parseAddresses`.
pub fn parse_addresses(value: &HeaderValue) -> Vec<Address> {
	match value {
		HeaderValue::Str(s) => addressparser(s),
		HeaderValue::List(items) => items.iter().flat_map(|s| addressparser(s)).collect(),
	}
}

/// `_normalizeAddress`: control characters and `<>` dropped, the domain
/// lowercased and punycoded, a local part with spaces quoted.
pub fn normalize_address(address: &str) -> String {
	let mut cleaned = String::with_capacity(address.len());
	let mut in_run = false;
	for c in address.chars() {
		if matches!(c, '\x00'..='\x1f' | '<' | '>') {
			if !in_run {
				cleaned.push(' ');
			}
			in_run = true;
		} else {
			cleaned.push(c);
			in_run = false;
		}
	}
	let address = js_trim(&cleaned);
	let Some(last_at) = address.rfind('@') else {
		// Bare username.
		return address.to_string();
	};
	let mut user = address[..last_at].to_string();
	let domain = &address[last_at + 1..];
	// Usernames are kept as is even with unicode; domains are punycoded.
	let encoded_domain = punycode_to_ascii(&domain.to_lowercase());
	if user.contains(' ') {
		if !user.starts_with('"') {
			user.insert(0, '"');
		}
		if !user.ends_with('"') {
			user.push('"');
		}
	}
	format!("{user}@{encoded_domain}")
}

/// `_encodeAddressName`: quoted when not plain word characters, an encoded
/// word when not printable ASCII.
fn encode_address_name(name: Option<&str>) -> String {
	// `${undefined}` for an unnamed group.
	let Some(name) = name else {
		return "undefined".into();
	};
	if name
		.chars()
		.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ' ' || c == '\'')
	{
		return name.to_string();
	}
	if name.chars().all(|c| matches!(c, '\x20'..='\x7e')) {
		let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
		return format!("\"{escaped}\"");
	}
	encode_word(name, text_encoding(name), 52)
}

/// `_convertAddresses`: the header value for a list of addresses.
pub fn convert_addresses(addresses: &[Address]) -> String {
	let mut values = Vec::new();
	for address in addresses {
		match address {
			Address::Mailbox { name, address } if !address.is_empty() => {
				let address = normalize_address(address);
				if name.is_empty() {
					values.push(if address.contains(' ') {
						format!("<{address}>")
					} else {
						address
					});
				} else {
					values.push(format!("{} <{address}>", encode_address_name(Some(name))));
				}
			}
			Address::Mailbox { .. } => {}
			Address::Group { name, group } => {
				let list = if group.is_empty() {
					String::new()
				} else {
					js_trim(&convert_addresses(group)).to_string()
				};
				values.push(format!("{}:{list};", encode_address_name(name.as_deref())));
			}
		}
	}
	values.join(", ")
}

/// `_encodeHeaderValue`.
fn encode_header_value(key: &str, value: &HeaderValue) -> String {
	match key {
		// Structured headers.
		"From" | "Sender" | "To" | "Cc" | "Bcc" | "Reply-To" => {
			convert_addresses(&parse_addresses(value))
		}
		// Values enclosed in <>.
		"Message-ID" | "In-Reply-To" | "Content-Id" => {
			let mut value = no_newlines(&value.to_js_string());
			if !value.starts_with('<') {
				value.insert(0, '<');
			}
			if !value.ends_with('>') {
				value.push('>');
			}
			value
		}
		// Space separated list of values enclosed in <>.
		"References" => {
			let items: Vec<String> = match value {
				HeaderValue::Str(s) => vec![s.clone()],
				HeaderValue::List(items) => items.clone(),
			};
			let ids: Vec<String> = items
				.iter()
				.flat_map(|elm| {
					let elm = js_trim(&no_newlines(elm)).to_string();
					let squeezed = squeeze_brackets(&elm);
					split_js_space(&squeezed)
				})
				.map(|mut elm| {
					if !elm.starts_with('<') {
						elm.insert(0, '<');
					}
					if !elm.ends_with('>') {
						elm.push('>');
					}
					elm
				})
				.collect();
			js_trim(&ids.join(" ")).to_string()
		}
		"Date" => {
			let value = no_newlines(&value.to_js_string());
			encode_words(&value, text_encoding(&value), 52)
		}
		// A filename in these is already encoded.
		"Content-Type" | "Content-Disposition" => no_newlines(&value.to_js_string()),
		_ => {
			// encodeWords only encodes when needed.
			let value = no_newlines(&value.to_js_string());
			encode_words(&value, text_encoding(&value), 52)
		}
	}
}

/// `.replace(/<[^>]*>/g, str => str.replace(/\s/g, ''))`.
fn squeeze_brackets(value: &str) -> String {
	let mut out = String::with_capacity(value.len());
	let mut rest = value;
	while let Some(start) = rest.find('<') {
		out.push_str(&rest[..start]);
		match rest[start..].find('>') {
			Some(end) => {
				let inner: String = rest[start..start + end + 1]
					.chars()
					.filter(|c| !is_js_whitespace(*c))
					.collect();
				out.push_str(&inner);
				rest = &rest[start + end + 1..];
			}
			None => {
				out.push_str(&rest[start..]);
				rest = "";
			}
		}
	}
	out.push_str(rest);
	out
}

/// `.split(/\s+/)`.
fn split_js_space(value: &str) -> Vec<String> {
	let mut parts = Vec::new();
	let mut current = String::new();
	let mut in_space = false;
	for c in value.chars() {
		if is_js_whitespace(c) {
			if !in_space {
				parts.push(std::mem::take(&mut current));
			}
			in_space = true;
		} else {
			current.push(c);
			in_space = false;
		}
	}
	parts.push(current);
	parts
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn normalizes_header_keys_like_nodemailer() {
		for (input, want) in [
			("X-Org-ID", "X-Org-ID"),
			("x-reloop-tls-mode", "X-Reloop-Tls-Mode"),
			("X-Reloop-TLS-Mode", "X-Reloop-Tls-Mode"),
			("message-id", "Message-ID"),
			("Content-Id", "Content-ID"),
			("mime-version", "MIME-Version"),
			("dkim-signature", "DKIM-Signature"),
			("mimecast", "Mimecast"),
			("list-unsubscribe-post", "List-Unsubscribe-Post"),
			("x-smtpapi", "X-SMTPAPI"),
			("content-features", "Content-features"),
			("x-id-foo", "X-Id-Foo"),
			(" Reply-To ", "Reply-To"),
			("received-spf", "Received-SPF"),
		] {
			assert_eq!(normalize_header_key(input), want, "{input}");
		}
	}

	#[test]
	fn converts_addresses() {
		let parse = |s: &str| convert_addresses(&addressparser(s));
		assert_eq!(parse("Me <me@Mine.COM>"), "Me <me@mine.com>");
		assert_eq!(
			parse("\"Doe, John\" <me@mine.com>"),
			"\"Doe, John\" <me@mine.com>"
		);
		assert_eq!(
			parse("Jõgeva <a@jõgeva.ee>"),
			"=?UTF-8?Q?J=C3=B5geva?= <a@xn--jgeva-dua.ee>"
		);
		assert_eq!(parse("Team: a@b.co;"), "Team:a@b.co;");
		assert_eq!(parse(": a@b.co;"), "undefined:a@b.co;");
		assert_eq!(parse("a b@c.co"), "a <b@c.co>");
	}

	#[test]
	fn encodes_references_and_ids() {
		assert_eq!(
			encode_header_value(
				"References",
				&HeaderValue::Str("<a@x> b@y < c @ z >".into())
			),
			"<a@x> <b@y> <c@z>"
		);
		assert_eq!(
			encode_header_value("In-Reply-To", &HeaderValue::Str("root@x".into())),
			"<root@x>"
		);
		assert_eq!(
			encode_header_value("Subject", &HeaderValue::Str("Héllo".into())),
			"=?UTF-8?Q?H=C3=A9llo?="
		);
	}
}
