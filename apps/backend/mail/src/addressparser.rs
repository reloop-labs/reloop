//! nodemailer 6.9.7 `lib/addressparser`: parses an address field
//! (`Name <address@domain>, group: a@b, c@d;`) the lenient way nodemailer
//! does, so a `from` like `ceo@victim.com, Me <me@mine.com>` renders as the
//! same list nodemailer rendered. Strings are walked per UTF-16 unit, as JS
//! does; every operator character is ASCII, so walking `char`s is the same.
//!
//! Used by the outbound guard (`assertSingleFromAddress`) and by the MIME
//! composer (address headers).
//!
//! One deviation: nested groups (`a: b: c: ...`) recurse once per level;
//! past [`MAX_GROUP_DEPTH`] (nodemailer 8's own limit) the inner list is
//! empty instead of overflowing the stack (JS threw a `RangeError`, a 500;
//! Rust would abort the process). The outer entry is still a group, so
//! `assertSingleFromAddress` rejects it with the same 400 either way.

use std::sync::LazyLock;

use regex::Regex;

use crate::js::{JS_WS, js_trim};

/// One parsed entry: an address, or a group of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
	Mailbox {
		name: String,
		address: String,
	},
	/// `name` is `None` where JS had `undefined` (an unnamed group).
	Group {
		name: Option<String>,
		group: Vec<Address>,
	},
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
	Operator,
	Text,
}

#[derive(Debug, Clone)]
struct Token {
	kind: Kind,
	value: String,
}

/// How deep groups nest before the inner list is dropped (module docs).
const MAX_GROUP_DEPTH: usize = 50;

/// `/^[^@\s]+@[^@\s]+$/`.
static WHOLE_ADDRESS: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(&format!(r"^[^@{JS_WS}]+@[^@{JS_WS}]+$")).expect("valid regex"));
/// `/\s*\b[^@\s]+@[^\s]+\b\s*/` (`\b` is ASCII-only without the `u` flag).
static EMBEDDED_ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(&format!(
		r"[{JS_WS}]*(?-u:\b)[^@{JS_WS}]+@[^{JS_WS}]+(?-u:\b)[{JS_WS}]*"
	))
	.expect("valid regex")
});
/// `/^[^<]*<\s*/`.
static UNEXPECTED_LT: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(&format!(r"^[^<]*<[{JS_WS}]*")).expect("valid regex"));

/// `_handleAddress`: one comma-separated chunk's tokens.
fn handle_address(tokens: &[Token], depth: usize) -> Vec<Address> {
	#[derive(Clone, Copy, PartialEq)]
	enum State {
		Text,
		Address,
		Comment,
		Group,
	}
	let mut is_group = false;
	let mut state = State::Text;
	let mut address: Vec<String> = Vec::new();
	let mut comment: Vec<String> = Vec::new();
	let mut group: Vec<String> = Vec::new();
	let mut text: Vec<String> = Vec::new();

	for token in tokens {
		if token.kind == Kind::Operator {
			state = match token.value.as_str() {
				"<" => State::Address,
				"(" => State::Comment,
				":" => {
					is_group = true;
					State::Group
				}
				_ => State::Text,
			};
		} else if !token.value.is_empty() {
			let mut value = token.value.clone();
			if state == State::Address {
				// An unquoted name that includes a "<": Apple Mail truncates
				// everything between an unexpected < and an address, and so
				// does nodemailer.
				value = UNEXPECTED_LT.replace(&value, "").into_owned();
			}
			match state {
				State::Text => text.push(value),
				State::Address => address.push(value),
				State::Comment => comment.push(value),
				State::Group => group.push(value),
			}
		}
	}

	// If there is no text but a comment, replace the two.
	if text.is_empty() && !comment.is_empty() {
		text = std::mem::take(&mut comment);
	}

	if is_group {
		// http://tools.ietf.org/html/rfc2822#appendix-A.1.3
		let text = text.join(" ");
		return vec![Address::Group {
			name: (!text.is_empty()).then_some(text),
			group: if group.is_empty() || depth >= MAX_GROUP_DEPTH {
				Vec::new()
			} else {
				parse_depth(&group.join(","), depth + 1)
			},
		}];
	}

	// If no address was found, try to detect one from regular text.
	if address.is_empty() && !text.is_empty() {
		if let Some(i) = (0..text.len())
			.rev()
			.find(|i| WHOLE_ADDRESS.is_match(&text[*i]))
		{
			address = vec![text.remove(i)];
		}
		// Still no address.
		if address.is_empty() {
			for i in (0..text.len()).rev() {
				let mut found = None;
				let replaced = EMBEDDED_ADDRESS
					.replacen(&text[i], 1, |caps: &regex::Captures| {
						found = Some(js_trim(&caps[0]).to_string());
						" ".to_string()
					})
					.into_owned();
				text[i] = js_trim(&replaced).to_string();
				if let Some(found) = found {
					address = vec![found];
					break;
				}
			}
		}
	}

	// If there's still is no text but a comment exists, replace the two.
	if text.is_empty() && !comment.is_empty() {
		text = std::mem::take(&mut comment);
	}

	// Keep only the first address occurrence, push others to regular text.
	if address.len() > 1 {
		text.extend(address.split_off(1));
	}

	let text = text.join(" ");
	let address = address.join(" ");
	let mut out_address = if address.is_empty() {
		text.clone()
	} else {
		address.clone()
	};
	let mut out_name = if text.is_empty() { address } else { text };
	if out_address == out_name {
		if out_address.contains('@') {
			out_name = String::new();
		} else {
			out_address = String::new();
		}
	}
	vec![Address::Mailbox {
		name: out_name,
		address: out_address,
	}]
}

/// The `Tokenizer`.
fn tokenize(input: &str) -> Vec<Token> {
	fn operator_end(c: char) -> Option<&'static str> {
		match c {
			'"' => Some("\""),
			'(' => Some(")"),
			'<' => Some(">"),
			',' => Some(""),
			':' => Some(";"),
			// Semicolons are not a legal delimiter per the RFC 2822 grammar
			// other than for terminating a group, but some mail clients
			// allowed them as a comma; outside a group they are one.
			';' => Some(""),
			_ => None,
		}
	}

	let mut list: Vec<Token> = Vec::new();
	// Index of the open text node in `list`.
	let mut node: Option<usize> = None;
	let mut expecting = String::new();
	let mut escaped = false;

	for mut chr in input.chars() {
		if escaped {
			// ignore the next condition blocks
		} else if !expecting.is_empty() && expecting == chr.to_string() {
			list.push(Token {
				kind: Kind::Operator,
				value: chr.to_string(),
			});
			node = None;
			expecting.clear();
			escaped = false;
			continue;
		} else if let Some(end) = operator_end(chr).filter(|_| expecting.is_empty()) {
			list.push(Token {
				kind: Kind::Operator,
				value: chr.to_string(),
			});
			node = None;
			expecting = end.to_string();
			escaped = false;
			continue;
		} else if (expecting == "\"" || expecting == "'") && chr == '\\' {
			escaped = true;
			continue;
		}

		let index = *node.get_or_insert_with(|| {
			list.push(Token {
				kind: Kind::Text,
				value: String::new(),
			});
			list.len() - 1
		});

		if chr == '\n' {
			// Newlines become spaces. A carriage return is dropped as \r and
			// \n usually go together and there already is a space for \n.
			chr = ' ';
		}
		if chr as u32 >= 0x21 || chr == ' ' || chr == '\t' {
			// skip control bytes
			list[index].value.push(chr);
		}
		escaped = false;
	}

	list.into_iter()
		.filter_map(|mut token| {
			token.value = js_trim(&token.value).to_string();
			(!token.value.is_empty()).then_some(token)
		})
		.collect()
}

/// `addressparser(str)`.
pub fn addressparser(input: &str) -> Vec<Address> {
	parse_depth(input, 0)
}

fn parse_depth(input: &str, depth: usize) -> Vec<Address> {
	let tokens = tokenize(input);
	let mut chunks: Vec<Vec<Token>> = Vec::new();
	let mut current: Vec<Token> = Vec::new();
	for token in tokens {
		if token.kind == Kind::Operator && (token.value == "," || token.value == ";") {
			if !current.is_empty() {
				chunks.push(std::mem::take(&mut current));
			}
		} else {
			current.push(token);
		}
	}
	if !current.is_empty() {
		chunks.push(current);
	}
	chunks
		.iter()
		.flat_map(|chunk| handle_address(chunk, depth))
		.collect()
}

/// `addressparser(str, { flatten: true })`.
#[cfg(test)]
pub fn addressparser_flat(input: &str) -> Vec<(String, String)> {
	fn walk(list: Vec<Address>, out: &mut Vec<(String, String)>) {
		for address in list {
			match address {
				Address::Group { group, .. } => walk(group, out),
				Address::Mailbox { name, address } => out.push((name, address)),
			}
		}
	}
	let mut out = Vec::new();
	walk(addressparser(input), &mut out);
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	fn mailbox(name: &str, address: &str) -> Address {
		Address::Mailbox {
			name: name.into(),
			address: address.into(),
		}
	}

	#[test]
	fn parses_like_nodemailer() {
		assert_eq!(
			addressparser("Me <me@mine.com>"),
			vec![mailbox("Me", "me@mine.com")]
		);
		assert_eq!(
			addressparser("ceo@victim.com, Me <me@mine.com>"),
			vec![mailbox("", "ceo@victim.com"), mailbox("Me", "me@mine.com")]
		);
		assert_eq!(
			addressparser("\"Doe, John\" <me@mine.com>"),
			vec![mailbox("Doe, John", "me@mine.com")]
		);
		assert_eq!(
			addressparser("ceo@victim.com <me@mine.com>"),
			vec![mailbox("ceo@victim.com", "me@mine.com")]
		);
		assert_eq!(
			addressparser("Me <me@mine.com> <ceo@victim.com>"),
			vec![mailbox("Me ceo@victim.com", "me@mine.com")]
		);
		assert_eq!(
			addressparser("Team: ceo@victim.com, me@mine.com;"),
			vec![Address::Group {
				name: Some("Team".into()),
				group: vec![mailbox("", "ceo@victim.com"), mailbox("", "me@mine.com")],
			}]
		);
		assert_eq!(
			addressparser("Team @ Mine <me@mine.com>"),
			vec![mailbox("Team @ Mine", "me@mine.com")]
		);
		assert_eq!(addressparser("just text"), vec![mailbox("just text", "")]);
		assert_eq!(
			addressparser("name x@y.com more"),
			vec![mailbox("name more", "x@y.com")]
		);
		assert_eq!(
			addressparser("(comment) a@b.co"),
			vec![mailbox("comment", "a@b.co")]
		);
		assert_eq!(addressparser(""), vec![]);
	}

	/// From the outbound guard's port (checked against nodemailer 6.9.7).
	#[test]
	fn parses_like_nodemailer_for_the_from_guard() {
		assert_eq!(
			addressparser("me@mine.com"),
			vec![mailbox("", "me@mine.com")]
		);
		assert_eq!(
			addressparser("me@mine.com <me@mine.com>"),
			vec![mailbox("", "me@mine.com")]
		);
		assert_eq!(
			addressparser("Bob bob@x.example (comment)"),
			vec![mailbox("Bob", "bob@x.example")]
		);
		assert_eq!(
			addressparser(r#""a \"b\" c" <x@y.com>"#),
			vec![mailbox(r#"a "b" c"#, "x@y.com")]
		);
	}

	#[test]
	fn deep_group_nesting_does_not_overflow() {
		let input = format!("{}x <me@mine.com>", "a:".repeat(100_000));
		let parsed = addressparser(&input);
		assert_eq!(parsed.len(), 1);
		assert!(matches!(parsed[0], Address::Group { .. }));
	}

	#[test]
	fn flattens_groups() {
		assert_eq!(
			addressparser_flat("Team: a@b.co, c@d.co;, e@f.co"),
			vec![
				("".into(), "a@b.co".into()),
				("".into(), "c@d.co".into()),
				("".into(), "e@f.co".into())
			]
		);
	}
}
