//! A port of mailsplit's `MessageSplitter` and `MimeNode` for one in-memory
//! message: the raw bytes are cut into a node tree and a list of events
//! (`node`, `body`, `data`) exactly where the streaming splitter cut them,
//! including its quirks (the line break before a boundary belongs to the
//! boundary, an unterminated last line is a separate body write).
//!
//! Bounds: at most [`MAX_CHILD_NODES`] nodes and [`MAX_HEAD_SIZE`] header
//! bytes per node, as in mailsplit. Over either, splitting stops; what was
//! split so far is still used (the TS parser swallowed the error the same
//! way, though it could lose a few more trailing parts).

use std::ops::Range;

use super::header::{self, HeaderLine, Structured, decode_words, get_first, parse_header_value};

pub const MAX_HEAD_SIZE: usize = 1024 * 1024;
pub const MAX_CHILD_NODES: usize = 1000;

#[derive(Debug, Clone, Default)]
pub struct SplitNode {
	pub parent: Option<usize>,
	pub root: bool,
	parent_boundary: Option<Vec<u8>>,
	header_bytes: Vec<u8>,
	pub headers: Option<Vec<HeaderLine>>,
	pub content_type: Option<String>,
	pub multipart: Option<String>,
	boundary: Option<Vec<u8>>,
	pub encoding: String,
	pub charset: Option<String>,
	pub disposition: Option<String>,
	pub filename: Option<String>,
	pub flowed: bool,
	pub del_sp: bool,
	pub message_node: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
	Body,
	Data,
}

#[derive(Debug, Clone)]
pub enum Event {
	Node(usize),
	Line {
		node: usize,
		kind: LineKind,
		value: Range<usize>,
	},
}

pub struct Split {
	pub nodes: Vec<SplitNode>,
	pub events: Vec<Event>,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
	Head,
	Body,
}

struct Splitter<'a> {
	raw: &'a [u8],
	nodes: Vec<SplitNode>,
	events: Vec<Event>,
	tree: Vec<usize>,
	node: usize,
	state: State,
	node_counter: usize,
}

struct TooLarge;

impl Splitter<'_> {
	fn new_node(&mut self, parent: Option<usize>) {
		let parent_boundary = parent.and_then(|p| self.nodes[p].boundary.clone());
		self.nodes.push(SplitNode {
			parent,
			root: parent.is_none(),
			parent_boundary,
			..SplitNode::default()
		});
		self.node = self.nodes.len() - 1;
		self.state = State::Head;
		self.node_counter += 1;
	}

	fn compare_boundary(line: &[u8], startpos: usize, boundary: &[u8]) -> u8 {
		if line.len() < boundary.len() + 3 + startpos || line.len() > boundary.len() + 6 + startpos
		{
			return 0;
		}
		for (i, b) in boundary.iter().enumerate() {
			if line[i + 2 + startpos] != *b {
				return 0;
			}
		}
		for (pos, &c) in line[boundary.len() + 2 + startpos..].iter().enumerate() {
			if pos == 0 && (c == b'\r' || c == b'\n') {
				return 1;
			}
			if (pos == 0 || pos == 1) && c != b'-' {
				return 0;
			}
			if pos == 2 && c != b'\r' && c != b'\n' {
				return 0;
			}
			if pos == 3 && c != b'\n' {
				return 0;
			}
		}
		2
	}

	fn check_boundary(&self, line: &[u8]) -> u8 {
		let mut startpos = 0;
		if !line.is_empty() && (line[0] == b'\r' || line[0] == b'\n') {
			startpos += 1;
			if line.len() >= 2 && (line[0] == b'\r' || line[1] == b'\n') {
				startpos += 1;
			}
		}
		if line.len() < 4
			|| line.get(startpos) != Some(&b'-')
			|| line.get(startpos + 1) != Some(&b'-')
		{
			return 0;
		}
		let node = &self.nodes[self.node];
		if let Some(boundary) = &node.boundary {
			let found = Self::compare_boundary(line, startpos, boundary);
			if found > 0 {
				return found;
			}
		}
		if let Some(boundary) = &node.parent_boundary {
			let found = Self::compare_boundary(line, startpos, boundary);
			if found > 0 {
				return found + 2;
			}
		}
		0
	}

	/// `processLine`: `Ok(None)` when the line produced nothing.
	fn process_line(
		&mut self,
		range: Range<usize>,
		last: bool,
	) -> Result<Option<(Event, bool)>, TooLarge> {
		if self.node_counter > MAX_CHILD_NODES {
			return Err(TooLarge);
		}
		let line = &self.raw[range.clone()];
		let boundary = self.check_boundary(line);
		if boundary > 0 {
			let mut flush = false;
			match boundary {
				1 => {
					self.new_node(Some(self.node));
					flush = true;
				}
				3 => {
					let mut parent = self.nodes[self.node].parent;
					if let Some(p) = parent
						&& self.nodes[p].content_type.as_deref() == Some("message/rfc822")
					{
						parent = self.nodes[p].parent;
					}
					self.new_node(parent);
					flush = true;
				}
				4 => {
					let current = self.node;
					if !self.nodes[current].header_bytes.is_empty()
						&& self.nodes[current].headers.is_none()
					{
						self.parse_headers(current);
						self.events.push(Event::Node(current));
					}
					if let Some(top) = self.tree.pop() {
						self.node = top;
					}
					self.state = State::Body;
				}
				_ => {}
			}
			return Ok(Some((
				Event::Line {
					node: self.node,
					kind: LineKind::Data,
					value: range,
				},
				flush,
			)));
		}

		match self.state {
			State::Head => {
				let current = self.node;
				self.nodes[current].header_bytes.extend_from_slice(line);
				if self.nodes[current].header_bytes.len() > MAX_HEAD_SIZE {
					return Err(TooLarge);
				}
				if last || line == b"\n" || line == b"\r\n" {
					self.parse_headers(current);
					let node = &self.nodes[current];
					let embedded = node.content_type.as_deref() == Some("message/rfc822")
						&& (node.encoding.is_empty()
							|| matches!(node.encoding.as_str(), "7bit" | "8bit" | "binary"))
						&& node.disposition.as_deref() == Some("inline");
					if embedded {
						self.nodes[current].message_node = Some(true);
						self.new_node(Some(current));
						if let Some(grandparent) = self.nodes[current].parent {
							let boundary = self.nodes[grandparent].boundary.clone();
							let child = self.node;
							self.nodes[child].parent_boundary = boundary;
						}
					} else {
						if self.nodes[current].content_type.as_deref() == Some("message/rfc822") {
							self.nodes[current].message_node = Some(false);
						}
						self.state = State::Body;
						if self.nodes[current].multipart.is_some()
							&& self.nodes[current].boundary.is_some()
						{
							self.tree.push(current);
						}
					}
					return Ok(Some((Event::Node(current), false)));
				}
				Ok(None)
			}
			State::Body => {
				let kind = if self.nodes[self.node].multipart.is_some() {
					LineKind::Data
				} else {
					LineKind::Body
				};
				Ok(Some((
					Event::Line {
						node: self.node,
						kind,
						value: range,
					},
					false,
				)))
			}
		}
	}

	/// `MimeNode.parseHeaders`.
	fn parse_headers(&mut self, id: usize) {
		if self.nodes[id].headers.is_some() {
			return;
		}
		let lines = header::parse_lines(&self.nodes[id].header_bytes);
		let disposition = parse_header_value(&get_first(&lines, "content-disposition"));
		let content_header = if lines.iter().any(|l| l.key == "content-type") {
			get_first(&lines, "content-type")
		} else {
			let from_filename = disposition
				.param("filename")
				.filter(|f| !f.is_empty())
				.and_then(path_extension)
				.map(|ext| detect_mime_type(&ext).to_string());
			from_filename.unwrap_or_else(|| {
				if disposition
					.value
					.as_deref()
					.is_some_and(|v| v.eq_ignore_ascii_case("attachment"))
				{
					"application/octet-stream".into()
				} else {
					"text/plain".into()
				}
			})
		};
		let content_type: Structured = parse_header_value(&content_header);
		let encoding = strip_comment(&get_first(&lines, "content-transfer-encoding"))
			.to_lowercase()
			.trim()
			.to_string();
		let node = &mut self.nodes[id];
		node.encoding = encoding;
		node.content_type = content_type
			.value
			.as_deref()
			.map(|v| v.to_lowercase().trim().to_string())
			.filter(|v| !v.is_empty());
		node.charset = content_type
			.param("charset")
			.filter(|c| !c.is_empty())
			.map(str::to_string);
		node.disposition = disposition
			.value
			.as_deref()
			.map(|v| v.to_lowercase().trim().to_string())
			.filter(|v| !v.is_empty())
			.map(|v| decode_words(&v));
		node.filename = disposition
			.param("filename")
			.filter(|f| !f.is_empty())
			.or_else(|| content_type.param("name").filter(|f| !f.is_empty()))
			.map(decode_words);
		if content_type
			.param("format")
			.is_some_and(|f| f.to_lowercase().trim() == "flowed")
		{
			node.flowed = true;
			node.del_sp = content_type
				.param("delsp")
				.is_some_and(|d| d.to_lowercase().trim() == "yes");
		}
		node.multipart = node.content_type.as_deref().and_then(|ct| {
			let slash = ct.find('/')?;
			(&ct[..slash] == "multipart" && slash + 1 < ct.len())
				.then(|| ct[slash + 1..].to_string())
		});
		// `Buffer.from(boundary)`: the Latin-1 string's UTF-8 bytes.
		node.boundary = content_type
			.param("boundary")
			.filter(|b| !b.is_empty())
			.map(|b| b.as_bytes().to_vec());
		node.headers = Some(lines);
	}

	fn emit(&mut self, event: Event) {
		self.events.push(event);
	}

	fn run(mut self) -> Split {
		let raw = self.raw;
		let len = raw.len();
		let mut pos = 0usize;
		let mut i = 0usize;
		// `group`: the run of same-kind lines not pushed yet.
		let mut group: Option<(usize, LineKind, Range<usize>)> = None;
		let mut groupstart = 0usize;
		let mut groupend = 0usize;
		let mut failed = false;

		let strip = |nodes: &[SplitNode],
		             group: &(usize, LineKind, Range<usize>),
		             end: &mut usize,
		             start: usize| {
			if group.1 == LineKind::Body
				&& *end >= start
				&& nodes[group.0].parent.is_some()
				&& *end > 0
				&& raw[*end - 1] == b'\n'
			{
				*end -= 1;
				if *end >= start && *end > 0 && raw[*end - 1] == b'\r' {
					*end -= 1;
				}
			}
		};

		while i < len {
			if raw[i] != b'\n' {
				i += 1;
				continue;
			}
			let start = pos;
			i += 1;
			pos = i;
			let (data, flush) = match self.process_line(start..i, false) {
				Err(TooLarge) => {
					failed = true;
					break;
				}
				Ok(None) => continue,
				Ok(Some(found)) => found,
			};
			if flush {
				if let Some(mut g) = group.take() {
					strip(&self.nodes, &g, &mut groupend, groupstart);
					if groupstart != groupend {
						g.2 = groupstart..groupend;
					}
					self.emit(Event::Line {
						node: g.0,
						kind: g.1,
						value: g.2,
					});
					groupstart = i;
				}
				self.emit(data);
				groupend = i;
				continue;
			}
			let data_kind = match &data {
				Event::Line { kind, .. } => Some(*kind),
				Event::Node(_) => None,
			};
			if data_kind.is_some() && group.as_ref().map(|g| g.1) == data_kind {
				groupend = i;
				continue;
			}
			if let Some(g) = group.as_ref() {
				let g = g.clone();
				strip(&self.nodes, &g, &mut groupend, groupstart);
				if groupstart != groupend {
					self.emit(Event::Line {
						node: g.0,
						kind: g.1,
						value: groupstart..groupend,
					});
					group = None;
				}
			}
			match data {
				Event::Node(_) => {
					self.emit(data);
					groupstart = i;
					groupend = i;
				}
				Event::Line { node, kind, value } => {
					group = Some((node, kind, value));
					groupstart = groupend;
					groupend = i;
				}
			}
		}

		if !failed {
			if let Some(g) = group.as_ref()
				&& pos > groupstart
				&& g.1 == LineKind::Body
				&& self.nodes[g.0].parent.is_some()
				&& raw[pos - 1] == b'\n'
			{
				pos -= 1;
				if pos >= groupstart && pos > 0 && raw[pos - 1] == b'\r' {
					pos -= 1;
				}
			}
			if let Some(g) = group.take()
				&& pos > groupstart
			{
				self.emit(Event::Line {
					node: g.0,
					kind: g.1,
					value: groupstart..pos,
				});
			}
			// `_flush`: the unterminated tail (possibly empty) as a last line.
			if let Ok(Some((data, _))) = self.process_line(pos..len, true) {
				let keep = match &data {
					Event::Node(_) => true,
					Event::Line { value, .. } => !value.is_empty(),
				};
				if keep {
					self.emit(data);
				}
			}
		}

		Split {
			nodes: self.nodes,
			events: self.events,
		}
	}
}

/// `.replace(/\(.*\)/g, '')`: from the first `(` to the last `)` after it.
fn strip_comment(value: &str) -> String {
	match value.find('(') {
		Some(open) => match value[open..].rfind(')') {
			Some(close) => format!("{}{}", &value[..open], &value[open + close + 1..]),
			None => value.to_string(),
		},
		None => value.to_string(),
	}
}

/// `path.parse(filename).ext` without the dot.
fn path_extension(filename: &str) -> Option<String> {
	let base = filename.rsplit('/').next().unwrap_or(filename);
	let dot = base.rfind('.')?;
	if dot == 0 {
		return None;
	}
	let ext = &base[dot + 1..];
	(!ext.is_empty()).then(|| ext.to_string())
}

/// `libmime.detectMimeType` for the extensions that matter here (anything
/// unknown is `application/octet-stream`, as in libmime).
pub fn detect_mime_type(name: &str) -> &'static str {
	let cleaned: String = name
		.to_lowercase()
		.chars()
		.filter(|c| !c.is_whitespace())
		.collect();
	let cleaned = cleaned.trim_start_matches('.');
	let ext = cleaned.rsplit('.').next().unwrap_or(cleaned);
	match ext {
		"txt" => "text/plain",
		"html" | "htm" => "text/html",
		"csv" => "text/csv",
		"ics" => "text/calendar",
		"eml" => "message/rfc822",
		"png" => "image/png",
		"jpg" | "jpeg" | "jpe" => "image/jpeg",
		"gif" => "image/gif",
		"bmp" => "image/bmp",
		"webp" => "image/webp",
		"svg" => "image/svg+xml",
		"ico" => "image/x-icon",
		"tif" | "tiff" => "image/tiff",
		"pdf" => "application/pdf",
		"zip" => "application/zip",
		"json" => "application/json",
		"xml" => "application/xml",
		"doc" => "application/msword",
		"docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
		"xls" => "application/vnd.ms-excel",
		"xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
		_ => "application/octet-stream",
	}
}

/// Splits `raw` like mailsplit did.
pub fn split(raw: &[u8]) -> Split {
	let mut splitter = Splitter {
		raw,
		nodes: Vec::new(),
		events: Vec::new(),
		tree: Vec::new(),
		node: 0,
		state: State::Head,
		node_counter: 0,
	};
	splitter.new_node(None);
	splitter.tree.push(0);
	splitter.run()
}
