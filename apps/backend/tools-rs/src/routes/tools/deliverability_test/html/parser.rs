//! A port of htmlparser2 8 (tokenizer + parser, HTML mode, entities
//! decoded) and domhandler, the HTML reader html-to-text uses. It is not an
//! HTML5 parser: tags close by htmlparser2's implied-close table and stack
//! search, `script`/`style`/`title` are raw text, and entities follow the
//! `entities` package's rules (legacy names without `;` in text only).
//!
//! Linear time: each state consumes one character or fast-forwards to a
//! delimiter; the tree is built without recursion.

use super::entities::{ENTITIES, numeric};

/// A DOM node. Element kinds other than `Tag` (script, style) and comments
/// are kept as `Other`: html-to-text skips them.
#[derive(Debug, Clone)]
pub enum NodeKind {
	Document,
	Element {
		name: String,
		attribs: Vec<(String, String)>,
	},
	Text(String),
	Other,
}

#[derive(Debug, Clone)]
pub struct Node {
	pub kind: NodeKind,
	pub parent: Option<usize>,
	pub children: Vec<usize>,
}

impl Node {
	pub fn name(&self) -> Option<&str> {
		match &self.kind {
			NodeKind::Element { name, .. } => Some(name),
			_ => None,
		}
	}

	pub fn attr(&self, key: &str) -> Option<&str> {
		match &self.kind {
			NodeKind::Element { attribs, .. } => attribs
				.iter()
				.find(|(k, _)| k == key)
				.map(|(_, v)| v.as_str()),
			_ => None,
		}
	}
}

/// The parsed document; node 0 is the document root.
pub struct Dom {
	pub nodes: Vec<Node>,
}

// --------------------------------------------------------------- builder --

struct Builder {
	nodes: Vec<Node>,
	tag_stack: Vec<usize>,
	last_text: Option<usize>,
}

impl Builder {
	fn add(&mut self, kind: NodeKind) -> usize {
		let parent = *self.tag_stack.last().unwrap_or(&0);
		let id = self.nodes.len();
		self.nodes.push(Node {
			kind,
			parent: Some(parent),
			children: Vec::new(),
		});
		self.nodes[parent].children.push(id);
		self.last_text = None;
		id
	}

	fn open(&mut self, name: &str, attribs: Vec<(String, String)>) {
		let kind = if name == "script" || name == "style" {
			NodeKind::Other
		} else {
			NodeKind::Element {
				name: name.to_string(),
				attribs,
			}
		};
		let id = self.add(kind);
		self.tag_stack.push(id);
	}

	fn close(&mut self) {
		self.last_text = None;
		if self.tag_stack.len() > 1 {
			self.tag_stack.pop();
		}
	}

	fn text(&mut self, data: &str) {
		if data.is_empty() {
			return;
		}
		if let Some(id) = self.last_text
			&& let NodeKind::Text(text) = &mut self.nodes[id].kind
		{
			text.push_str(data);
			return;
		}
		let id = self.add(NodeKind::Text(data.to_string()));
		self.last_text = Some(id);
	}

	fn other(&mut self) {
		self.add(NodeKind::Other);
	}
}

// ---------------------------------------------------------------- parser --

const VOID: &[&str] = &[
	"area", "base", "basefont", "br", "col", "command", "embed", "frame", "hr", "img", "input",
	"isindex", "keygen", "link", "meta", "param", "source", "track", "wbr",
];
const FORM_TAGS: &[&str] = &[
	"input", "option", "optgroup", "select", "button", "datalist", "textarea",
];
const P: &[&str] = &["p"];

fn implies_close(name: &str) -> Option<&'static [&'static str]> {
	Some(match name {
		"tr" => &["tr", "th", "td"],
		"th" => &["th"],
		"td" => &["thead", "th", "td"],
		"body" => &["head", "link", "script"],
		"li" => &["li"],
		"p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "address" | "article" | "aside"
		| "blockquote" | "details" | "div" | "dl" | "fieldset" | "figcaption" | "figure"
		| "footer" | "form" | "header" | "hr" | "main" | "nav" | "ol" | "pre" | "section"
		| "table" | "ul" => P,
		"select" | "input" | "output" | "button" | "datalist" | "textarea" => FORM_TAGS,
		"option" => &["option"],
		"optgroup" => &["optgroup", "option"],
		"dd" | "dt" => &["dd", "dt"],
		"rt" | "rp" => &["rt", "rp"],
		"tbody" | "tfoot" => &["thead", "tbody"],
		_ => return None,
	})
}

fn is_void(name: &str) -> bool {
	VOID.contains(&name)
}

fn is_foreign(name: &str) -> bool {
	matches!(name, "math" | "svg")
}

fn is_html_integration(name: &str) -> bool {
	matches!(
		name,
		"mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml" | "foreignobject" | "desc" | "title"
	)
}

struct Parser {
	dom: Builder,
	stack: Vec<String>,
	foreign: Vec<bool>,
	tagname: String,
	attribname: String,
	attribvalue: String,
	attribs: Option<Vec<(String, String)>>,
}

impl Parser {
	fn emit_open_tag(&mut self, name: String) {
		if let Some(closes) = implies_close(&name) {
			while let Some(top) = self.stack.last() {
				if !closes.contains(&top.as_str()) {
					break;
				}
				self.stack.pop();
				self.dom.close();
			}
		}
		if !is_void(&name) {
			self.stack.push(name.clone());
			if is_foreign(&name) {
				self.foreign.push(true);
			} else if is_html_integration(&name) {
				self.foreign.push(false);
			}
		}
		self.tagname = name;
		self.attribs = Some(Vec::new());
	}

	fn end_open_tag(&mut self) {
		if let Some(attribs) = self.attribs.take() {
			let name = self.tagname.clone();
			self.dom.open(&name, attribs);
		}
		if is_void(&self.tagname) {
			self.dom.close();
		}
		self.tagname.clear();
	}

	fn on_close_tag(&mut self, name: String) {
		if is_foreign(&name) || is_html_integration(&name) {
			self.foreign.pop();
		}
		if !is_void(&name) {
			if let Some(pos) = self.stack.iter().rposition(|n| *n == name) {
				while self.stack.len() > pos {
					self.stack.pop();
					self.dom.close();
				}
			} else if name == "p" {
				self.emit_open_tag("p".into());
				self.close_current_tag();
			}
		} else if name == "br" {
			self.dom.open("br", Vec::new());
			self.dom.close();
		}
	}

	fn on_self_closing(&mut self) {
		if self.foreign.last().copied().unwrap_or(false) {
			self.close_current_tag();
		} else {
			self.end_open_tag();
		}
	}

	fn close_current_tag(&mut self) {
		let name = self.tagname.clone();
		self.end_open_tag();
		if self.stack.last() == Some(&name) {
			self.dom.close();
			self.stack.pop();
		}
	}

	fn on_attrib_end(&mut self) {
		let name = std::mem::take(&mut self.attribname);
		let value = std::mem::take(&mut self.attribvalue);
		if let Some(attribs) = self.attribs.as_mut()
			&& !attribs.iter().any(|(k, _)| *k == name)
		{
			attribs.push((name, value));
		}
	}

	fn on_end(&mut self) {
		while self.stack.pop().is_some() {
			self.dom.close();
		}
	}
}

// ------------------------------------------------------------- tokenizer --

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
	Text,
	BeforeTagName,
	InTagName,
	InSelfClosingTag,
	BeforeClosingTagName,
	InClosingTagName,
	AfterClosingTagName,
	BeforeAttributeName,
	InAttributeName,
	AfterAttributeName,
	BeforeAttributeValue,
	InAttributeValueDq,
	InAttributeValueSq,
	InAttributeValueNq,
	BeforeDeclaration,
	InDeclaration,
	InProcessingInstruction,
	BeforeComment,
	CdataSequence,
	InSpecialComment,
	InCommentLike,
	BeforeSpecialS,
	SpecialStartSequence,
	InSpecialTag,
	BeforeEntity,
	BeforeNumericEntity,
	InNamedEntity,
	InNumericEntity,
	InHexEntity,
}

const CDATA: &[char] = &['C', 'D', 'A', 'T', 'A', '['];
const CDATA_END: &[char] = &[']', ']', '>'];
const COMMENT_END: &[char] = &['-', '-', '>'];
const SCRIPT_END: &[char] = &['<', '/', 's', 'c', 'r', 'i', 'p', 't'];
const STYLE_END: &[char] = &['<', '/', 's', 't', 'y', 'l', 'e'];
const TITLE_END: &[char] = &['<', '/', 't', 'i', 't', 'l', 'e'];

fn is_whitespace(c: char) -> bool {
	matches!(c, ' ' | '\n' | '\t' | '\u{0C}' | '\r')
}

fn is_end_of_tag_section(c: char) -> bool {
	c == '/' || c == '>' || is_whitespace(c)
}

fn lower(c: char) -> char {
	// `c | 0x20` on the UTF-16 unit, as the TS compares.
	char::from_u32(c as u32 | 0x20).unwrap_or(c)
}

struct Tokenizer<'a> {
	buf: &'a [char],
	state: State,
	base_state: State,
	section_start: usize,
	index: usize,
	is_special: bool,
	sequence: &'static [char],
	sequence_index: usize,
	/// Named entity: the characters seen after `&`, the longest match so
	/// far (length in characters after `&`, replacement).
	entity_name: String,
	entity_match: Option<(usize, String)>,
	entity_result: u64,
	entity_excess: usize,
	parser: Parser,
}

impl Tokenizer<'_> {
	fn slice(&self, start: usize, end: usize) -> String {
		self.buf[start.min(end)..end].iter().collect()
	}

	fn emit_text(&mut self, start: usize, end: usize) {
		let text = self.slice(start, end);
		self.parser.dom.text(&text);
	}

	fn emit_attrib_data(&mut self, start: usize, end: usize) {
		let data = self.slice(start, end);
		self.parser.attribvalue.push_str(&data);
	}

	fn in_text_context(&self) -> bool {
		matches!(self.base_state, State::Text | State::InSpecialTag)
	}

	fn emit_partial(&mut self, start: usize, end: usize) {
		if self.in_text_context() {
			self.emit_text(start, end);
		} else {
			self.emit_attrib_data(start, end);
		}
	}

	fn emit_decoded(&mut self, value: &str) {
		if self.in_text_context() {
			self.parser.dom.text(value);
		} else {
			self.parser.attribvalue.push_str(value);
		}
	}

	fn fast_forward_to(&mut self, c: char) -> bool {
		while self.index + 1 < self.buf.len() {
			self.index += 1;
			if self.buf[self.index] == c {
				return true;
			}
		}
		self.index = self.buf.len().saturating_sub(1);
		false
	}

	fn start_special(&mut self, sequence: &'static [char], offset: usize) {
		self.is_special = true;
		self.sequence = sequence;
		self.sequence_index = offset;
		self.state = State::SpecialStartSequence;
	}

	fn state_text(&mut self, c: char) {
		if c == '<' {
			if self.index > self.section_start {
				self.emit_text(self.section_start, self.index);
			}
			self.state = State::BeforeTagName;
			self.section_start = self.index;
		} else if c == '&' {
			self.state = State::BeforeEntity;
		}
	}

	fn state_special_start_sequence(&mut self, c: char) {
		let is_end = self.sequence_index == self.sequence.len();
		let is_match = if is_end {
			is_end_of_tag_section(c)
		} else {
			lower(c) == self.sequence[self.sequence_index]
		};
		if !is_match {
			self.is_special = false;
		} else if !is_end {
			self.sequence_index += 1;
			return;
		}
		self.sequence_index = 0;
		self.state = State::InTagName;
		self.state_in_tag_name(c);
	}

	fn state_in_special_tag(&mut self, c: char) {
		if self.sequence_index == self.sequence.len() {
			if c == '>' || is_whitespace(c) {
				let end_of_text = self.index - self.sequence.len();
				if self.section_start < end_of_text {
					self.emit_text(self.section_start, end_of_text);
				}
				self.is_special = false;
				self.section_start = end_of_text + 2;
				self.state_in_closing_tag_name(c);
				return;
			}
			self.sequence_index = 0;
		}
		if lower(c) == self.sequence[self.sequence_index] {
			self.sequence_index += 1;
		} else if self.sequence_index == 0 {
			if self.sequence == TITLE_END {
				if c == '&' {
					self.state = State::BeforeEntity;
				}
			} else if self.fast_forward_to('<') {
				self.sequence_index = 1;
			}
		} else {
			self.sequence_index = usize::from(c == '<');
		}
	}

	fn state_cdata_sequence(&mut self, c: char) {
		if c == CDATA[self.sequence_index] {
			self.sequence_index += 1;
			if self.sequence_index == CDATA.len() {
				self.state = State::InCommentLike;
				self.sequence = CDATA_END;
				self.sequence_index = 0;
				self.section_start = self.index + 1;
			}
		} else {
			self.sequence_index = 0;
			self.state = State::InDeclaration;
			self.state_in_declaration(c);
		}
	}

	fn state_in_comment_like(&mut self, c: char) {
		if c == self.sequence[self.sequence_index] {
			self.sequence_index += 1;
			if self.sequence_index == self.sequence.len() {
				// Comments and CDATA (a comment in HTML mode) carry no text.
				self.parser.dom.other();
				self.sequence_index = 0;
				self.section_start = self.index + 1;
				self.state = State::Text;
			}
		} else if self.sequence_index == 0 {
			if self.fast_forward_to(self.sequence[0]) {
				self.sequence_index = 1;
			}
		} else if c != self.sequence[self.sequence_index - 1] {
			self.sequence_index = 0;
		}
	}

	fn state_before_tag_name(&mut self, c: char) {
		if c == '!' {
			self.state = State::BeforeDeclaration;
			self.section_start = self.index + 1;
		} else if c == '?' {
			self.state = State::InProcessingInstruction;
			self.section_start = self.index + 1;
		} else if c.is_ascii_alphabetic() {
			let l = lower(c);
			self.section_start = self.index;
			if l == TITLE_END[2] {
				self.start_special(TITLE_END, 3);
			} else {
				self.state = if l == SCRIPT_END[2] {
					State::BeforeSpecialS
				} else {
					State::InTagName
				};
			}
		} else if c == '/' {
			self.state = State::BeforeClosingTagName;
		} else {
			self.state = State::Text;
			self.state_text(c);
		}
	}

	fn state_in_tag_name(&mut self, c: char) {
		if is_end_of_tag_section(c) {
			let name = self.slice(self.section_start, self.index).to_lowercase();
			self.parser.emit_open_tag(name);
			self.section_start = usize::MAX;
			self.state = State::BeforeAttributeName;
			self.state_before_attribute_name(c);
		}
	}

	fn state_before_closing_tag_name(&mut self, c: char) {
		if is_whitespace(c) {
		} else if c == '>' {
			self.state = State::Text;
		} else {
			self.state = if c.is_ascii_alphabetic() {
				State::InClosingTagName
			} else {
				State::InSpecialComment
			};
			self.section_start = self.index;
		}
	}

	fn state_in_closing_tag_name(&mut self, c: char) {
		if c == '>' || is_whitespace(c) {
			let name = self.slice(self.section_start, self.index).to_lowercase();
			self.parser.on_close_tag(name);
			self.section_start = usize::MAX;
			self.state = State::AfterClosingTagName;
			self.state_after_closing_tag_name(c);
		}
	}

	fn state_after_closing_tag_name(&mut self, c: char) {
		if c == '>' || self.fast_forward_to('>') {
			self.state = State::Text;
			self.base_state = State::Text;
			self.section_start = self.index + 1;
		}
	}

	fn state_before_attribute_name(&mut self, c: char) {
		if c == '>' {
			self.parser.end_open_tag();
			if self.is_special {
				self.state = State::InSpecialTag;
				self.sequence_index = 0;
			} else {
				self.state = State::Text;
			}
			self.base_state = self.state;
			self.section_start = self.index + 1;
		} else if c == '/' {
			self.state = State::InSelfClosingTag;
		} else if !is_whitespace(c) {
			self.state = State::InAttributeName;
			self.section_start = self.index;
		}
	}

	fn state_in_self_closing_tag(&mut self, c: char) {
		if c == '>' {
			self.parser.on_self_closing();
			self.state = State::Text;
			self.base_state = State::Text;
			self.section_start = self.index + 1;
			self.is_special = false;
		} else if !is_whitespace(c) {
			self.state = State::BeforeAttributeName;
			self.state_before_attribute_name(c);
		}
	}

	fn state_in_attribute_name(&mut self, c: char) {
		if c == '=' || is_end_of_tag_section(c) {
			self.parser.attribname = self.slice(self.section_start, self.index).to_lowercase();
			self.section_start = usize::MAX;
			self.state = State::AfterAttributeName;
			self.state_after_attribute_name(c);
		}
	}

	fn state_after_attribute_name(&mut self, c: char) {
		if c == '=' {
			self.state = State::BeforeAttributeValue;
		} else if c == '/' || c == '>' {
			self.parser.on_attrib_end();
			self.state = State::BeforeAttributeName;
			self.state_before_attribute_name(c);
		} else if !is_whitespace(c) {
			self.parser.on_attrib_end();
			self.state = State::InAttributeName;
			self.section_start = self.index;
		}
	}

	fn state_before_attribute_value(&mut self, c: char) {
		if c == '"' {
			self.state = State::InAttributeValueDq;
			self.section_start = self.index + 1;
		} else if c == '\'' {
			self.state = State::InAttributeValueSq;
			self.section_start = self.index + 1;
		} else if !is_whitespace(c) {
			self.section_start = self.index;
			self.state = State::InAttributeValueNq;
			self.state_in_attribute_value_nq(c);
		}
	}

	fn handle_in_attribute_value(&mut self, c: char, quote: char) {
		if c == quote {
			self.emit_attrib_data(self.section_start, self.index);
			self.section_start = usize::MAX;
			self.parser.on_attrib_end();
			self.state = State::BeforeAttributeName;
		} else if c == '&' {
			self.base_state = self.state;
			self.state = State::BeforeEntity;
		}
	}

	fn state_in_attribute_value_nq(&mut self, c: char) {
		if is_whitespace(c) || c == '>' {
			self.emit_attrib_data(self.section_start, self.index);
			self.section_start = usize::MAX;
			self.parser.on_attrib_end();
			self.state = State::BeforeAttributeName;
			self.state_before_attribute_name(c);
		} else if c == '&' {
			self.base_state = self.state;
			self.state = State::BeforeEntity;
		}
	}

	fn state_before_declaration(&mut self, c: char) {
		if c == '[' {
			self.state = State::CdataSequence;
			self.sequence_index = 0;
		} else {
			self.state = if c == '-' {
				State::BeforeComment
			} else {
				State::InDeclaration
			};
		}
	}

	fn state_in_declaration(&mut self, c: char) {
		if c == '>' || self.fast_forward_to('>') {
			self.parser.dom.other();
			self.state = State::Text;
			self.section_start = self.index + 1;
		}
	}

	fn state_in_processing_instruction(&mut self, c: char) {
		if c == '>' || self.fast_forward_to('>') {
			self.parser.dom.other();
			self.state = State::Text;
			self.section_start = self.index + 1;
		}
	}

	fn state_before_comment(&mut self, c: char) {
		if c == '-' {
			self.state = State::InCommentLike;
			self.sequence = COMMENT_END;
			self.sequence_index = 2;
			self.section_start = self.index + 1;
		} else {
			self.state = State::InDeclaration;
		}
	}

	fn state_in_special_comment(&mut self, c: char) {
		if c == '>' || self.fast_forward_to('>') {
			self.parser.dom.other();
			self.state = State::Text;
			self.section_start = self.index + 1;
		}
	}

	fn state_before_special_s(&mut self, c: char) {
		let l = lower(c);
		if l == SCRIPT_END[3] {
			self.start_special(SCRIPT_END, 4);
		} else if l == STYLE_END[3] {
			self.start_special(STYLE_END, 4);
		} else {
			self.state = State::InTagName;
			self.state_in_tag_name(c);
		}
	}

	// Entities.

	fn state_before_entity(&mut self, c: char) {
		self.entity_excess = 1;
		self.entity_result = 0;
		if c == '#' {
			self.state = State::BeforeNumericEntity;
		} else if c == '&' {
		} else {
			self.entity_name.clear();
			self.entity_match = None;
			self.state = State::InNamedEntity;
			self.state_in_named_entity(c);
		}
	}

	fn state_in_named_entity(&mut self, c: char) {
		self.entity_excess += 1;
		let table = &*ENTITIES;
		// The name so far plus `c` must still be a prefix of some entity
		// (with its `;`), or we stop here and emit the best match.
		let mut candidate = self.entity_name.clone();
		candidate.push(c);
		let is_semicolon = c == ';';
		let name_part = candidate
			.strip_suffix(';')
			.unwrap_or(&candidate)
			.to_string();
		let continues = if is_semicolon {
			table.decode.contains_key(name_part.as_str())
		} else {
			c.is_ascii_alphanumeric()
				&& candidate.len() <= table.longest_name
				&& prefix_exists(&candidate)
		};
		if !continues {
			self.emit_named_entity();
			self.index -= 1;
			return;
		}
		self.entity_name = candidate;
		let full_match = if is_semicolon {
			Some(name_part)
		} else if self.in_text_context() && table.legacy.contains(self.entity_name.as_str()) {
			Some(self.entity_name.clone())
		} else {
			None
		};
		if let Some(name) = full_match {
			let entity_start = self.index + 1 - self.entity_excess;
			if entity_start > self.section_start {
				self.emit_partial(self.section_start, entity_start);
			}
			let value = table.decode.get(name.as_str()).cloned().unwrap_or_default();
			self.entity_match = Some((self.entity_name.chars().count(), value));
			self.entity_excess = 0;
			self.section_start = self.index + 1;
			if is_semicolon {
				self.emit_named_entity();
			}
		}
	}

	fn emit_named_entity(&mut self) {
		self.state = self.base_state;
		if let Some((_, value)) = self.entity_match.take() {
			self.emit_decoded(&value);
		}
	}

	fn state_before_numeric_entity(&mut self, c: char) {
		if lower(c) == 'x' {
			self.entity_excess += 1;
			self.state = State::InHexEntity;
		} else {
			self.state = State::InNumericEntity;
			self.state_in_numeric_entity(c);
		}
	}

	fn emit_numeric_entity(&mut self, strict: bool) {
		let entity_start = self.index - self.entity_excess - 1;
		let number_start = entity_start + 2 + usize::from(self.state == State::InHexEntity);
		if number_start != self.index {
			if entity_start > self.section_start {
				self.emit_partial(self.section_start, entity_start);
			}
			self.section_start = self.index + usize::from(strict);
			let decoded = numeric(self.entity_result).to_string();
			self.emit_decoded(&decoded);
		}
		self.state = self.base_state;
	}

	fn state_in_numeric_entity(&mut self, c: char) {
		if c == ';' {
			self.emit_numeric_entity(true);
		} else if c.is_ascii_digit() {
			self.entity_result = self
				.entity_result
				.saturating_mul(10)
				.saturating_add(u64::from(c as u32 - '0' as u32));
			self.entity_excess += 1;
		} else {
			if self.in_text_context() {
				self.emit_numeric_entity(false);
			} else {
				self.state = self.base_state;
			}
			self.index -= 1;
		}
	}

	fn state_in_hex_entity(&mut self, c: char) {
		if c == ';' {
			self.emit_numeric_entity(true);
		} else if let Some(digit) = c.to_digit(16) {
			self.entity_result = self
				.entity_result
				.saturating_mul(16)
				.saturating_add(u64::from(digit));
			self.entity_excess += 1;
		} else {
			if self.in_text_context() {
				self.emit_numeric_entity(false);
			} else {
				self.state = self.base_state;
			}
			self.index -= 1;
		}
	}

	fn run(&mut self) {
		while self.index < self.buf.len() {
			let c = self.buf[self.index];
			match self.state {
				State::Text => self.state_text(c),
				State::SpecialStartSequence => self.state_special_start_sequence(c),
				State::InSpecialTag => self.state_in_special_tag(c),
				State::CdataSequence => self.state_cdata_sequence(c),
				State::InAttributeValueDq => self.handle_in_attribute_value(c, '"'),
				State::InAttributeName => self.state_in_attribute_name(c),
				State::InCommentLike => self.state_in_comment_like(c),
				State::InSpecialComment => self.state_in_special_comment(c),
				State::BeforeAttributeName => self.state_before_attribute_name(c),
				State::InTagName => self.state_in_tag_name(c),
				State::InClosingTagName => self.state_in_closing_tag_name(c),
				State::BeforeTagName => self.state_before_tag_name(c),
				State::AfterAttributeName => self.state_after_attribute_name(c),
				State::InAttributeValueSq => self.handle_in_attribute_value(c, '\''),
				State::BeforeAttributeValue => self.state_before_attribute_value(c),
				State::BeforeClosingTagName => self.state_before_closing_tag_name(c),
				State::AfterClosingTagName => self.state_after_closing_tag_name(c),
				State::BeforeSpecialS => self.state_before_special_s(c),
				State::InAttributeValueNq => self.state_in_attribute_value_nq(c),
				State::InSelfClosingTag => self.state_in_self_closing_tag(c),
				State::InDeclaration => self.state_in_declaration(c),
				State::BeforeDeclaration => self.state_before_declaration(c),
				State::BeforeComment => self.state_before_comment(c),
				State::InProcessingInstruction => self.state_in_processing_instruction(c),
				State::InNamedEntity => self.state_in_named_entity(c),
				State::BeforeEntity => self.state_before_entity(c),
				State::InHexEntity => self.state_in_hex_entity(c),
				State::InNumericEntity => self.state_in_numeric_entity(c),
				State::BeforeNumericEntity => self.state_before_numeric_entity(c),
			}
			self.index += 1;
		}
		self.cleanup();
		self.finish();
	}

	fn cleanup(&mut self) {
		if self.section_start != self.index && self.section_start != usize::MAX {
			if self.state == State::Text
				|| (self.state == State::InSpecialTag && self.sequence_index == 0)
			{
				self.emit_text(self.section_start, self.index);
				self.section_start = self.index;
			} else if matches!(
				self.state,
				State::InAttributeValueDq | State::InAttributeValueSq | State::InAttributeValueNq
			) {
				self.emit_attrib_data(self.section_start, self.index);
				self.section_start = self.index;
			}
		}
	}

	fn finish(&mut self) {
		if self.state == State::InNamedEntity {
			self.emit_named_entity();
		}
		if self.section_start < self.index {
			let end = self.buf.len();
			match self.state {
				State::InCommentLike => self.parser.dom.other(),
				State::InNumericEntity | State::InHexEntity if self.in_text_context() => {
					self.emit_numeric_entity(false);
				}
				State::InTagName
				| State::BeforeAttributeName
				| State::BeforeAttributeValue
				| State::AfterAttributeName
				| State::InAttributeName
				| State::InAttributeValueSq
				| State::InAttributeValueDq
				| State::InAttributeValueNq
				| State::InClosingTagName => {}
				_ => self.emit_text(self.section_start, end),
			}
		}
		self.parser.on_end();
	}
}

/// Whether some entity name starts with `prefix`.
fn prefix_exists(prefix: &str) -> bool {
	use std::{collections::HashSet, sync::LazyLock};
	static PREFIXES: LazyLock<HashSet<String>> = LazyLock::new(|| {
		let mut set = HashSet::new();
		for name in ENTITIES.decode.keys() {
			for end in 1..=name.len() {
				if name.is_char_boundary(end) {
					set.insert(name[..end].to_string());
				}
			}
		}
		set
	});
	PREFIXES.contains(prefix)
}

/// `htmlparser2.parseDocument(html, { decodeEntities: true })`.
pub fn parse(html: &str) -> Dom {
	let chars: Vec<char> = html.chars().collect();
	let mut tokenizer = Tokenizer {
		buf: &chars,
		state: State::Text,
		base_state: State::Text,
		section_start: 0,
		index: 0,
		is_special: false,
		sequence: COMMENT_END,
		sequence_index: 0,
		entity_name: String::new(),
		entity_match: None,
		entity_result: 0,
		entity_excess: 0,
		parser: Parser {
			dom: Builder {
				nodes: vec![Node {
					kind: NodeKind::Document,
					parent: None,
					children: Vec::new(),
				}],
				tag_stack: vec![0],
				last_text: None,
			},
			stack: Vec::new(),
			foreign: Vec::new(),
			tagname: String::new(),
			attribname: String::new(),
			attribvalue: String::new(),
			attribs: None,
		},
	};
	tokenizer.run();
	Dom {
		nodes: tokenizer.parser.dom.nodes,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn texts(html: &str) -> Vec<String> {
		parse(html)
			.nodes
			.into_iter()
			.filter_map(|n| match n.kind {
				NodeKind::Text(t) => Some(t),
				_ => None,
			})
			.collect()
	}

	#[test]
	fn decodes_entities_like_htmlparser2() {
		assert_eq!(
			texts("a &amp; b &copy &notin; &noti; &bogus; &amp&#169;&#x263A;&#0;"),
			vec!["a & b © ∉ ¬i; &bogus; &©☺\u{fffd}"]
		);
		// Script text is raw (entities kept) and sits under a non-element node.
		assert_eq!(
			texts("<script>var a = '&amp;'</script>x"),
			vec!["var a = '&amp;'", "x"]
		);
		let dom = parse(r#"<a href="x?a=1&copy=2&amp;b">t</a>"#);
		assert_eq!(dom.nodes[1].attr("href"), Some("x?a=1&copy=2&b"));
	}

	#[test]
	fn implied_closes() {
		let dom = parse("<p>a<p>b</p></p><ul><li>1<li>2</ul>");
		let names: Vec<_> = dom
			.nodes
			.iter()
			.filter_map(|n| n.name().map(str::to_string))
			.collect();
		assert_eq!(names, ["p", "p", "p", "ul", "li", "li"]);
	}
}
