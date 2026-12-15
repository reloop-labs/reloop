//! A port of html-to-text 9 `convert` with its default options (word wrap
//! at 80, uppercase headings, ` * ` lists, `> ` quotes, layout tables as
//! blocks) plus the React Email plain-text selectors `@reloop/db`'s
//! `htmlToText` passes:
//!
//! ```js
//! { selector: "img", format: "skip" },
//! { selector: "[data-skip-in-text=true]", format: "skip" },
//! { selector: "a", options: { linkBrackets: false } },
//! ```
//!
//! Copied from the tools service's port (mailparser's converter, the same
//! html-to-text 9 over htmlparser2 8).
//!
//! The walk is iterative. JS recursion failed with "Failed to parse HTML" a
//! little past 10,000 nested elements; [`MAX_DEPTH`] reproduces that limit.

use super::js::{len16, number_to_string};
use super::parser::{Dom, NodeKind};

/// Nested elements the TS converter survived (it overflowed the JS stack
/// between 10,000 and 15,000 depending on the elements).
pub const MAX_DEPTH: usize = 10_000;

/// `limits.maxInputLength`.
const MAX_INPUT_UNITS: usize = 1 << 24;
const WORDWRAP: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooDeep;

fn is_html_ws(c: char) -> bool {
	matches!(c, ' ' | '\t' | '\r' | '\n' | '\u{0C}' | '\u{200B}')
}

// ------------------------------------------------------ InlineTextBuilder --

struct Inline {
	lines: Vec<Vec<String>>,
	next_words: Vec<String>,
	max_line_length: usize,
	available: i64,
	stashed_space: bool,
	word_break_opportunity: bool,
}

impl Inline {
	fn new(max_line_length: usize) -> Self {
		Self {
			lines: Vec::new(),
			next_words: Vec::new(),
			max_line_length,
			available: max_line_length as i64,
			stashed_space: false,
			word_break_opportunity: false,
		}
	}

	fn push_word(&mut self, word: String, no_wrap: bool) {
		if self.available <= 0 && !no_wrap {
			self.start_new_line(1);
		}
		let is_line_start = self.next_words.is_empty();
		let len = len16(&word) as i64;
		let cost = len + if is_line_start { 0 } else { 1 };
		if cost <= self.available || no_wrap {
			self.next_words.push(word);
			self.available -= cost;
		} else {
			let mut parts = self.split_long_word(&word).into_iter();
			let first = parts.next().unwrap_or_default();
			if !is_line_start {
				self.start_new_line(1);
			}
			self.available -= len16(&first) as i64;
			self.next_words.push(first);
			for part in parts {
				self.start_new_line(1);
				self.available -= len16(&part) as i64;
				self.next_words.push(part);
			}
		}
	}

	fn pop_word(&mut self) -> Option<String> {
		let word = self.next_words.pop()?;
		let is_line_start = self.next_words.is_empty();
		self.available += len16(&word) as i64 + if is_line_start { 0 } else { 1 };
		Some(word)
	}

	fn concat_word(&mut self, word: String, no_wrap: bool) {
		if self.word_break_opportunity && len16(&word) as i64 > self.available {
			self.push_word(word, no_wrap);
			self.word_break_opportunity = false;
		} else {
			let joined = match self.pop_word() {
				Some(mut last) => {
					last.push_str(&word);
					last
				}
				None => word,
			};
			self.push_word(joined, no_wrap);
		}
	}

	fn start_new_line(&mut self, n: usize) {
		self.lines.push(std::mem::take(&mut self.next_words));
		for _ in 1..n {
			self.lines.push(Vec::new());
		}
		self.available = self.max_line_length as i64;
	}

	fn is_empty(&self) -> bool {
		self.lines.is_empty() && self.next_words.is_empty()
	}

	fn clear(&mut self) {
		self.lines.clear();
		self.next_words.clear();
		self.available = self.max_line_length as i64;
	}

	fn to_text(&self) -> String {
		let mut out = String::new();
		for (index, words) in self
			.lines
			.iter()
			.chain(std::iter::once(&self.next_words))
			.enumerate()
		{
			if index > 0 {
				out.push('\n');
			}
			out.push_str(&words.join(" "));
		}
		out
	}

	/// `splitLongWord` with no wrap characters: JS looked for
	/// `lastIndexOf(undefined)`, i.e. the text "undefined", so a long word is
	/// only split right after such an occurrence.
	fn split_long_word(&self, word: &str) -> Vec<String> {
		let max = self.max_line_length;
		let mut parts = Vec::new();
		let mut units: Vec<u16> = word.encode_utf16().collect();
		let needle: Vec<u16> = "undefined".encode_utf16().collect();
		while units.len() > max {
			let first = &units[..max];
			let split = first
				.windows(needle.len())
				.rposition(|w| w == needle.as_slice());
			match split {
				Some(at) => {
					parts.push(String::from_utf16_lossy(&first[..at + 1]));
					units.drain(..at + 1);
				}
				None => break,
			}
		}
		parts.push(String::from_utf16_lossy(&units));
		parts
	}
}

// ---------------------------------------------------- BlockTextBuilder --

#[derive(Clone, Copy, PartialEq)]
enum Kind {
	Block,
	List {
		max_prefix_length: usize,
		inter_row_line_breaks: usize,
	},
	ListItem,
}

struct Item {
	kind: Kind,
	leading_line_breaks: usize,
	inline: Inline,
	raw_text: String,
	stashed_line_breaks: usize,
	is_pre: bool,
	is_no_wrap: bool,
	prefix: String,
}

impl Item {
	fn new(kind: Kind, parent: Option<&Item>, leading: usize, max_line_length: usize) -> Self {
		Self {
			kind,
			leading_line_breaks: leading,
			inline: Inline::new(max_line_length),
			raw_text: String::new(),
			stashed_line_breaks: 0,
			is_pre: parent.is_some_and(|p| p.is_pre),
			is_no_wrap: parent.is_some_and(|p| p.is_no_wrap),
			prefix: String::new(),
		}
	}

	/// `getText(item)`, consuming the item.
	fn into_text(mut self) -> String {
		if !self.inline.is_empty() {
			self.raw_text.push_str(&self.inline.to_text());
		}
		self.raw_text
	}

	/// `addText`. Appends in place: JS strings concatenate as ropes, and
	/// rebuilding the parent text on every block was quadratic here.
	fn add_text(&mut self, text: &str, leading: usize, trailing: usize) {
		let line_breaks = self.stashed_line_breaks.max(leading);
		if !self.inline.is_empty() {
			let pending = self.inline.to_text();
			self.raw_text.push_str(&pending);
		}
		self.inline.clear();
		if self.raw_text.is_empty() {
			self.raw_text.push_str(text);
			self.leading_line_breaks = line_breaks;
		} else {
			for _ in 0..line_breaks {
				self.raw_text.push('\n');
			}
			self.raw_text.push_str(text);
		}
		self.stashed_line_breaks = trailing;
	}
}

#[derive(Clone, Copy)]
enum Transform {
	Upper,
	/// Collects the words of an anchor's content.
	Capture(usize),
}

struct Builder {
	stack: Vec<Item>,
	transforms: Vec<Transform>,
	captures: Vec<String>,
}

impl Builder {
	fn top(&mut self) -> &mut Item {
		self.stack
			.last_mut()
			.expect("the root block is never popped")
	}

	fn transform(&mut self, word: &str) -> String {
		let mut word = word.to_string();
		for t in self.transforms.iter().rev() {
			match *t {
				Transform::Upper => word = word.to_uppercase(),
				Transform::Capture(index) => {
					if !word.is_empty() {
						self.captures[index].push_str(&word);
					}
				}
			}
		}
		word
	}

	fn add_line_break(&mut self) {
		let top = self.top();
		if top.is_pre {
			top.raw_text.push('\n');
		} else {
			top.inline.start_new_line(1);
		}
	}

	fn add_word_break_opportunity(&mut self) {
		self.top().inline.word_break_opportunity = true;
	}

	fn add_inline(&mut self, text: &str, no_word_transform: bool) {
		if self.top().is_pre {
			self.top().raw_text.push_str(text);
			return;
		}
		let has_words = text.chars().any(|c| !is_html_ws(c));
		if text.is_empty() || (self.top().stashed_line_breaks > 0 && !has_words) {
			return;
		}
		let stashed = self.top().stashed_line_breaks;
		if stashed > 0 {
			self.top().inline.start_new_line(stashed);
		}
		// `shrinkWrapAdd`.
		let no_wrap = self.top().is_no_wrap;
		let previously_stashed = self.top().inline.stashed_space;
		let mut any = false;
		for (index, word) in text.split(is_html_ws).filter(|w| !w.is_empty()).enumerate() {
			any = true;
			let word = if no_word_transform || self.transforms.is_empty() {
				word.to_string()
			} else {
				self.transform(word)
			};
			let inline = &mut self.top().inline;
			if index == 0 && !(previously_stashed || text.starts_with(is_html_ws)) {
				inline.concat_word(word, no_wrap);
			} else {
				inline.push_word(word, no_wrap);
			}
		}
		let ends_with_ws = text.ends_with(is_html_ws);
		let top = self.top();
		top.inline.stashed_space = (previously_stashed && !any) || ends_with_ws;
		top.stashed_line_breaks = 0;
	}

	fn open_block(&mut self, leading: usize, reserved: usize, is_pre: bool) {
		let parent = self.stack.last();
		let max = parent
			.map_or(WORDWRAP, |p| p.inline.max_line_length)
			.saturating_sub(reserved)
			.max(20);
		let mut item = Item::new(Kind::Block, parent, leading, max);
		if is_pre {
			item.is_pre = true;
		}
		self.stack.push(item);
	}

	fn close_block(&mut self, trailing: usize, quote: bool) {
		let Some(block) = self.stack.pop() else {
			return;
		};
		let leading = block.leading_line_breaks;
		let stashed = block.stashed_line_breaks;
		let mut text = block.into_text();
		if quote {
			text = text
				.trim_matches('\n')
				.split('\n')
				.map(|line| format!("> {line}"))
				.collect::<Vec<_>>()
				.join("\n");
		}
		let trailing = stashed.max(trailing);
		self.top().add_text(&text, leading, trailing);
	}

	fn open_list(&mut self, max_prefix_length: usize, leading: usize) {
		let parent = self.stack.last();
		let max = parent.map_or(WORDWRAP, |p| p.inline.max_line_length);
		let item = Item::new(
			Kind::List {
				max_prefix_length,
				inter_row_line_breaks: 1,
			},
			parent,
			leading,
			max,
		);
		self.stack.push(item);
	}

	fn open_list_item(&mut self, prefix: String) {
		let Some(list) = self.stack.last() else {
			return;
		};
		let Kind::List {
			max_prefix_length,
			inter_row_line_breaks,
		} = list.kind
		else {
			return;
		};
		let prefix_length = len16(&prefix).max(max_prefix_length);
		let max = list
			.inline
			.max_line_length
			.saturating_sub(prefix_length)
			.max(20);
		let mut item = Item::new(Kind::ListItem, Some(list), inter_row_line_breaks, max);
		item.prefix = prefix;
		self.stack.push(item);
	}

	fn close_list_item(&mut self) {
		let Some(item) = self.stack.pop() else {
			return;
		};
		let list = self.top();
		let Kind::List {
			max_prefix_length,
			inter_row_line_breaks,
		} = list.kind
		else {
			return;
		};
		let prefix_length = len16(&item.prefix).max(max_prefix_length);
		let spacing = format!("\n{}", " ".repeat(prefix_length));
		let pad = prefix_length.saturating_sub(len16(&item.prefix));
		let trailing = item.stashed_line_breaks.max(inter_row_line_breaks);
		let leading = item.leading_line_breaks;
		let prefix = item.prefix.clone();
		let text = format!(
			"{prefix}{}{}",
			" ".repeat(pad),
			item.into_text().replace('\n', &spacing)
		);
		list.add_text(&text, leading, trailing);
	}

	fn close_list(&mut self, trailing: usize) {
		let Some(list) = self.stack.pop() else {
			return;
		};
		let leading = list.leading_line_breaks;
		let text = list.into_text();
		if !text.is_empty() {
			self.top().add_text(&text, leading, trailing);
		}
	}
}

// ------------------------------------------------------------------- walk --

enum Step {
	Node(usize),
	/// Closes the element opened at this depth.
	Leave,
	CloseBlock {
		trailing: usize,
		quote: bool,
	},
	PopTransform,
	EndAnchor {
		href: String,
		capture: usize,
	},
	OpenListItem(String),
	CloseListItem,
	CloseList(usize),
}

fn number_to_letters(mut num: i64, base_char: u8) -> String {
	let mut digits = Vec::new();
	loop {
		num -= 1;
		digits.push((num.rem_euclid(26)) as u8);
		num /= 26;
		if num <= 0 {
			break;
		}
	}
	digits
		.iter()
		.rev()
		.map(|d| (base_char + d) as char)
		.collect()
}

fn number_to_roman(num: i64) -> String {
	const I: [&str; 4] = ["I", "X", "C", "M"];
	const V: [&str; 3] = ["V", "L", "D"];
	let digits: Vec<usize> = num
		.to_string()
		.bytes()
		.rev()
		.map(|b| usize::from(b - b'0'))
		.collect();
	let mut parts: Vec<String> = Vec::new();
	for (i, v) in digits.iter().enumerate() {
		let i1 = I.get(i).copied().unwrap_or("");
		let part = if v % 5 < 4 {
			let five = if *v < 5 {
				""
			} else {
				V.get(i).copied().unwrap_or("")
			};
			format!("{five}{}", i1.repeat(v % 5))
		} else {
			let tail = if *v < 5 {
				V.get(i).copied().unwrap_or("")
			} else {
				I.get(i + 1).copied().unwrap_or("")
			};
			format!("{i1}{tail}")
		};
		parts.push(part);
	}
	parts.reverse();
	parts.concat()
}

fn list_prefix(kind: Option<&str>, index: f64) -> String {
	let integral = index.fract() == 0.0 && (1.0..1e15).contains(&index);
	let label = match (kind, integral) {
		(Some("a"), true) => number_to_letters(index as i64, b'a'),
		(Some("A"), true) => number_to_letters(index as i64, b'A'),
		(Some("i"), true) => number_to_roman(index as i64).to_lowercase(),
		(Some("I"), true) => number_to_roman(index as i64),
		_ => number_to_string(index),
	};
	format!(" {label}. ")
}

fn is_blank_text(text: &str) -> bool {
	text.chars().all(super::js::is_ws)
}

/// `convert(html, { selectors: PLAIN_TEXT_SELECTORS })` (before `.trim()`).
pub fn convert(html: &str) -> Result<String, TooDeep> {
	let html = if html.len() > MAX_INPUT_UNITS && len16(html) > MAX_INPUT_UNITS {
		super::js::slice16(html, MAX_INPUT_UNITS)
	} else {
		html
	};
	render(&super::parser::parse(html))
}

fn find_bases(dom: &Dom) -> Vec<usize> {
	let mut found = Vec::new();
	let mut stack: Vec<usize> = dom.nodes[0].children.iter().rev().copied().collect();
	while let Some(id) = stack.pop() {
		let node = &dom.nodes[id];
		let NodeKind::Element { name, .. } = &node.kind else {
			continue;
		};
		if name == "body" {
			found.push(id);
		} else {
			stack.extend(node.children.iter().rev().copied());
		}
	}
	if found.is_empty() {
		dom.nodes[0].children.clone()
	} else {
		found
	}
}

fn render(dom: &Dom) -> Result<String, TooDeep> {
	let mut builder = Builder {
		stack: vec![Item::new(Kind::Block, None, 1, WORDWRAP)],
		transforms: Vec::new(),
		captures: Vec::new(),
	};
	let mut steps: Vec<Step> = find_bases(dom).into_iter().rev().map(Step::Node).collect();
	let mut depth = 0usize;

	while let Some(step) = steps.pop() {
		match step {
			Step::Leave => depth -= 1,
			Step::CloseBlock { trailing, quote } => builder.close_block(trailing, quote),
			Step::PopTransform => {
				builder.transforms.pop();
			}
			Step::EndAnchor { href, capture } => {
				builder.transforms.pop();
				let text = std::mem::take(&mut builder.captures[capture]);
				// `linkBrackets: false`: ` ${href}` after the link text.
				let out = if text.is_empty() {
					href
				} else {
					format!(" {href}")
				};
				builder.add_inline(&out, true);
			}
			Step::OpenListItem(prefix) => builder.open_list_item(prefix),
			Step::CloseListItem => builder.close_list_item(),
			Step::CloseList(trailing) => builder.close_list(trailing),
			Step::Node(id) => {
				let node = &dom.nodes[id];
				let name = match &node.kind {
					NodeKind::Text(text) => {
						builder.add_inline(text, false);
						continue;
					}
					NodeKind::Element { name, .. } => name.as_str(),
					_ => continue,
				};
				// `[data-skip-in-text=true]` (more specific than any tag
				// selector, so it wins) and `img`: `format: "skip"`, the
				// element and its children produce nothing.
				if node.attr("data-skip-in-text") == Some("true") || name == "img" {
					continue;
				}
				depth += 1;
				if depth > MAX_DEPTH {
					return Err(TooDeep);
				}
				steps.push(Step::Leave);
				let children = |steps: &mut Vec<Step>| {
					steps.extend(node.children.iter().rev().map(|c| Step::Node(*c)));
				};
				match name {
					"a" => {
						let href = node
							.attr("href")
							.filter(|h| !h.is_empty())
							.map(|h| h.strip_prefix("mailto:").unwrap_or(h).to_string())
							.filter(|h| !h.starts_with('#') && !h.is_empty());
						match href {
							None => children(&mut steps),
							Some(href) => {
								let capture = builder.captures.len();
								builder.captures.push(String::new());
								builder.transforms.push(Transform::Capture(capture));
								steps.push(Step::EndAnchor { href, capture });
								children(&mut steps);
							}
						}
					}
					"article" | "aside" | "div" | "footer" | "form" | "header" | "main" | "nav"
					| "section" => {
						builder.open_block(1, 0, false);
						steps.push(Step::CloseBlock {
							trailing: 1,
							quote: false,
						});
						children(&mut steps);
					}
					"blockquote" => {
						builder.open_block(2, 2, false);
						steps.push(Step::CloseBlock {
							trailing: 2,
							quote: true,
						});
						children(&mut steps);
					}
					"br" => builder.add_line_break(),
					"h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
						let leading = if matches!(name, "h1" | "h2" | "h3") {
							3
						} else {
							2
						};
						builder.open_block(leading, 0, false);
						builder.transforms.push(Transform::Upper);
						steps.push(Step::CloseBlock {
							trailing: 2,
							quote: false,
						});
						steps.push(Step::PopTransform);
						children(&mut steps);
					}
					"hr" => {
						builder.open_block(2, 0, false);
						builder.add_inline(&"-".repeat(WORDWRAP), false);
						builder.close_block(2, false);
					}
					"ol" | "ul" => {
						let nested = node
							.parent
							.and_then(|p| dom.nodes[p].name())
							.is_some_and(|n| n == "li");
						let ordered = name == "ol";
						// `Number(elem.attribs.start || '1')`.
						let mut next_index = node
							.attr("start")
							.filter(|s| !s.is_empty())
							.map_or(1.0, |s| super::js::number(s).unwrap_or(f64::NAN));
						let kind = node.attr("type");
						let mut items: Vec<(usize, String)> = Vec::new();
						let mut max_prefix = 0;
						for &child in &node.children {
							let child_node = &dom.nodes[child];
							if let NodeKind::Text(text) = &child_node.kind
								&& is_blank_text(text)
							{
								continue;
							}
							if child_node.name() != Some("li") {
								items.push((child, String::new()));
								continue;
							}
							let mut prefix = if ordered {
								let p = list_prefix(kind, next_index);
								next_index += 1.0;
								p
							} else {
								" * ".to_string()
							};
							if nested {
								prefix = prefix.trim_start_matches(super::js::is_ws).to_string();
							}
							max_prefix = max_prefix.max(len16(&prefix));
							items.push((child, prefix));
						}
						if items.is_empty() {
							continue;
						}
						builder.open_list(max_prefix, if nested { 1 } else { 2 });
						steps.push(Step::CloseList(if nested { 1 } else { 2 }));
						for (child, prefix) in items.into_iter().rev() {
							steps.push(Step::CloseListItem);
							steps.push(Step::Node(child));
							steps.push(Step::OpenListItem(prefix));
						}
					}
					"p" => {
						builder.open_block(2, 0, false);
						steps.push(Step::CloseBlock {
							trailing: 2,
							quote: false,
						});
						children(&mut steps);
					}
					"pre" => {
						builder.open_block(2, 0, true);
						steps.push(Step::CloseBlock {
							trailing: 2,
							quote: false,
						});
						children(&mut steps);
					}
					"table" => {
						builder.open_block(2, 0, false);
						steps.push(Step::CloseBlock {
							trailing: 2,
							quote: false,
						});
						children(&mut steps);
					}
					"wbr" => builder.add_word_break_opportunity(),
					_ => children(&mut steps),
				}
			}
		}
	}
	builder.stack.truncate(1);
	Ok(builder.stack.pop().map(Item::into_text).unwrap_or_default())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn matches_html_to_text_defaults() {
		let text = convert(
			"<h1>Big Sale</h1><p>Hello <a href=\"https://x.example/a\">click here</a>.</p><ul><li>One</li><li>Two</li></ul>",
		)
		.unwrap();
		assert_eq!(
			text,
			"BIG SALE\n\nHello click here https://x.example/a.\n\n * One\n * Two"
		);
	}

	#[test]
	fn deep_nesting_fails_like_the_ts() {
		let deep = format!(
			"{}x{}",
			"<span>".repeat(MAX_DEPTH + 5),
			"</span>".repeat(MAX_DEPTH + 5)
		);
		assert_eq!(convert(&deep), Err(TooDeep));
		let ok = format!("{}x{}", "<span>".repeat(5000), "</span>".repeat(5000));
		assert_eq!(convert(&ok).as_deref(), Ok("x"));
	}

	#[test]
	fn roman_and_letters() {
		assert_eq!(number_to_roman(4), "IV");
		assert_eq!(number_to_roman(1994), "MCMXCIV");
		assert_eq!(number_to_letters(28, b'a'), "ab");
	}
}
