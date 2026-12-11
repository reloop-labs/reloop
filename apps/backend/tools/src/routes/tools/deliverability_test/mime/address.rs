//! Address headers as mailparser read them: nodemailer 8's `addressparser`
//! followed by mailparser's `decodeAddresses` (RFC 2047 names, punycode
//! domains).

use std::sync::LazyLock;

use regex::Regex;

use super::{
	super::js::{is_ws, trim},
	header::decode_words,
};

/// One parsed entry: an address, or a group with members.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Address {
	pub address: Option<String>,
	pub name: String,
	pub group: Option<Vec<Address>>,
}

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
	Operator,
	Text,
}

#[derive(Debug, Clone)]
struct Token {
	kind: TokenKind,
	value: String,
	no_break: bool,
}

fn operator_end(c: char) -> Option<&'static str> {
	match c {
		'"' => Some("\""),
		'(' => Some(")"),
		'<' => Some(">"),
		',' => Some(""),
		':' => Some(";"),
		';' => Some(""),
		_ => None,
	}
}

fn tokenize(input: &str) -> Vec<Token> {
	let chars: Vec<char> = input.chars().collect();
	let mut list: Vec<Token> = Vec::new();
	let mut expecting: Option<char> = None;
	let mut escaped = false;
	let mut open_text: Option<usize> = None;
	for (i, &chr) in chars.iter().enumerate() {
		let next = chars.get(i + 1).copied();
		if !escaped {
			if Some(chr) == expecting {
				let no_break =
					next.is_some_and(|n| !matches!(n, ' ' | '\t' | '\r' | '\n' | ',' | ';'));
				list.push(Token {
					kind: TokenKind::Operator,
					value: chr.to_string(),
					no_break,
				});
				open_text = None;
				expecting = None;
				escaped = false;
				continue;
			}
			if expecting.is_none()
				&& let Some(end) = operator_end(chr)
			{
				list.push(Token {
					kind: TokenKind::Operator,
					value: chr.to_string(),
					no_break: false,
				});
				open_text = None;
				expecting = end.chars().next();
				escaped = false;
				continue;
			}
			if matches!(expecting, Some('"' | '\'')) && chr == '\\' {
				escaped = true;
				continue;
			}
		}
		let index = match open_text {
			Some(index) => index,
			None => {
				list.push(Token {
					kind: TokenKind::Text,
					value: String::new(),
					no_break: false,
				});
				open_text = Some(list.len() - 1);
				list.len() - 1
			}
		};
		let chr = if chr == '\n' { ' ' } else { chr };
		if chr as u32 >= 0x21 || chr == ' ' || chr == '\t' {
			list[index].value.push(chr);
		}
		escaped = false;
	}
	list.into_iter()
		.filter_map(|mut token| {
			token.value = trim(&token.value).to_string();
			(!token.value.is_empty()).then_some(token)
		})
		.collect()
}

static ANGLE_PREFIX: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^[^<]*<\s*").expect("valid regex"));

fn looks_like_bare_address(text: &str) -> bool {
	let Some(at) = text.find('@') else {
		return false;
	};
	let (local, domain) = (&text[..at], &text[at + 1..]);
	!local.is_empty()
		&& !domain.is_empty()
		&& !local.chars().any(|c| c == '@' || is_ws(c))
		&& !domain.chars().any(|c| c == '@' || is_ws(c))
}

static EMBEDDED_ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
	let ws = super::super::js::WS_CLASS;
	Regex::new(&format!(
		r"(?:[{ws}])*(?-u:\b)[^@{ws}]+@[^{ws}]+(?-u:\b)(?:[{ws}])*"
	))
	.expect("valid regex")
});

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
	let mut text_quoted: Vec<bool> = Vec::new();
	let mut inside_quotes = false;

	for (i, token) in tokens.iter().enumerate() {
		let prev = i.checked_sub(1).map(|p| &tokens[p]);
		if token.kind == TokenKind::Operator {
			match token.value.as_str() {
				"<" => {
					state = State::Address;
					inside_quotes = false;
				}
				"(" => {
					state = State::Comment;
					inside_quotes = false;
				}
				":" => {
					state = State::Group;
					is_group = true;
					inside_quotes = false;
				}
				"\"" => {
					inside_quotes = !inside_quotes;
					state = State::Text;
				}
				_ => {
					state = State::Text;
					inside_quotes = false;
				}
			}
			continue;
		}
		if token.value.is_empty() {
			continue;
		}
		let mut value = token.value.clone();
		if state == State::Address {
			value = ANGLE_PREFIX.replace(&value, "").into_owned();
		}
		let list = match state {
			State::Text => &mut text,
			State::Address => &mut address,
			State::Comment => &mut comment,
			State::Group => &mut group,
		};
		if prev.is_some_and(|p| p.no_break) && !list.is_empty() {
			if let Some(last) = list.last_mut() {
				last.push_str(&value);
			}
			if state == State::Text
				&& inside_quotes
				&& let Some(last) = text_quoted.last_mut()
			{
				*last = true;
			}
		} else {
			list.push(value);
			if state == State::Text {
				text_quoted.push(inside_quotes);
			}
		}
	}

	if text.is_empty() && !comment.is_empty() {
		text = std::mem::take(&mut comment);
	}

	if is_group {
		let joined = text.join(" ");
		let mut members = Vec::new();
		if !group.is_empty() {
			for member in parse_depth(&group.join(","), depth + 1) {
				match member.group {
					Some(inner) => members.extend(inner),
					None => members.push(member),
				}
			}
		}
		return vec![Address {
			address: None,
			name: joined,
			group: Some(members),
		}];
	}

	if address.is_empty() && !text.is_empty() {
		for i in (0..text.len()).rev() {
			if !text_quoted.get(i).copied().unwrap_or(false) && looks_like_bare_address(&text[i]) {
				address = vec![text.remove(i)];
				if i < text_quoted.len() {
					text_quoted.remove(i);
				}
				break;
			}
		}
		if address.is_empty() {
			for i in (0..text.len()).rev() {
				if text_quoted.get(i).copied().unwrap_or(false) {
					continue;
				}
				if let Some(found) = EMBEDDED_ADDRESS.find(&text[i]) {
					address = vec![trim(found.as_str()).to_string()];
					let replaced =
						format!("{} {}", &text[i][..found.start()], &text[i][found.end()..]);
					text[i] = trim(&replaced).to_string();
					break;
				}
				text[i] = trim(&text[i]).to_string();
			}
		}
	}

	if text.is_empty() && !comment.is_empty() {
		text = std::mem::take(&mut comment);
	}
	if address.len() > 1 {
		let extra = address.split_off(1);
		text.extend(extra);
	}
	let text = text.join(" ");
	let address = address.join(" ");
	let mut entry = Address {
		address: Some(if !address.is_empty() {
			address.clone()
		} else {
			text.clone()
		}),
		name: if !text.is_empty() { text } else { address },
		group: None,
	};
	if entry.address.as_deref() == Some(entry.name.as_str()) {
		if entry.name.contains('@') {
			entry.name.clear();
		} else {
			entry.address = Some(String::new());
		}
	}
	vec![entry]
}

const MAX_NESTED_GROUP_DEPTH: usize = 50;

fn parse_depth(input: &str, depth: usize) -> Vec<Address> {
	if depth > MAX_NESTED_GROUP_DEPTH {
		return Vec::new();
	}
	let tokens = tokenize(input);
	let mut groups: Vec<Vec<Token>> = Vec::new();
	let mut current: Vec<Token> = Vec::new();
	for token in tokens {
		if token.kind == TokenKind::Operator && (token.value == "," || token.value == ";") {
			if !current.is_empty() {
				groups.push(std::mem::take(&mut current));
			}
		} else {
			current.push(token);
		}
	}
	if !current.is_empty() {
		groups.push(current);
	}
	let mut parsed: Vec<Address> = groups
		.iter()
		.flat_map(|tokens| handle_address(tokens, depth))
		.collect();
	// A display name split at its comma ("Smith, John <j@x>") is re-joined.
	let mut i = parsed.len().saturating_sub(1);
	while i > 0 {
		i -= 1;
		let merge = {
			let current = &parsed[i];
			let next = &parsed[i + 1];
			current.address.as_deref() == Some("")
				&& !current.name.is_empty()
				&& current.group.is_none()
				&& next.address.as_deref().is_some_and(|a| !a.is_empty())
				&& !next.name.is_empty()
		};
		if merge {
			let name = format!("{}, {}", parsed[i].name, parsed[i + 1].name);
			parsed[i + 1].name = name;
			parsed.remove(i);
		}
	}
	parsed
}

/// `addressparser(str)`.
pub fn parse(input: &str) -> Vec<Address> {
	parse_depth(input, 0)
}

static B_WORDS_ONLY: LazyLock<Regex> = LazyLock::new(|| {
	let ws = super::super::js::WS_CLASS;
	Regex::new(&format!(
		r"^(=\?([^?]+)\?[Bb]\?[^?]*\?=)([{ws}]*=\?([^?]+)\?[Bb]\?[^?]*\?=)*$"
	))
	.expect("valid regex")
});
static BRACKETED_ADDRESS: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"<[^<>]+@[^<>]+>").expect("valid regex"));
static ENCODED_WORD_IN_ADDRESS: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"=\?[^?]+\?[BbQq]\?[^?]*\?=").expect("valid regex"));

fn punycode_domain(address: &str) -> String {
	let Some(at) = address.rfind('@') else {
		return address.to_string();
	};
	let (local, domain) = address.split_at(at + 1);
	let mut labels = Vec::new();
	for label in domain.split('.') {
		if let Some(encoded) = label.strip_prefix("xn--") {
			match idna::punycode::decode_to_string(&encoded.to_lowercase()) {
				Some(decoded) => labels.push(decoded),
				None => return address.to_string(),
			}
		} else {
			labels.push(label.to_string());
		}
	}
	format!("{local}{}", labels.join("."))
}

/// mailparser `decodeAddresses`.
pub fn decode_addresses(addresses: &mut Vec<Address>) {
	let mut processed: Vec<bool> = vec![false; addresses.len()];
	let mut i = 0;
	while i < addresses.len() {
		let address = &mut addresses[i];
		address.name = trim(&address.name).to_string();
		let has_address = address.address.as_deref().is_some_and(|a| !a.is_empty());
		if !has_address && B_WORDS_ONLY.is_match(&address.name) && !processed[i] {
			let decoded = decode_words(&address.name);
			if BRACKETED_ADDRESS.is_match(&decoded) {
				let parsed = parse(&decoded);
				addresses.remove(i);
				processed.remove(i);
				for entry in parsed {
					addresses.push(entry);
					processed.push(true);
				}
				continue;
			}
			address.name = decoded;
			i += 1;
			continue;
		}
		if !address.name.is_empty() {
			address.name = decode_words(&address.name);
		}
		if let Some(addr) = address.address.clone()
			&& !addr.is_empty()
			&& ENCODED_WORD_IN_ADDRESS.is_match(&addr)
		{
			let decoded = decode_words(&addr);
			let plain = looks_like_bare_address(&decoded) && !decoded.contains("=?");
			address.address = Some(if plain { decoded } else { String::new() });
		}
		if let Some(addr) = address.address.clone()
			&& addr.contains("@xn--")
		{
			address.address = Some(punycode_domain(&addr));
		}
		if let Some(group) = address.group.as_mut() {
			decode_addresses(group);
		}
		i += 1;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn first(input: &str) -> (String, String) {
		let mut parsed = parse(input);
		decode_addresses(&mut parsed);
		let entry = parsed.into_iter().next().unwrap_or_default();
		(entry.address.unwrap_or_default(), entry.name)
	}

	#[test]
	fn parses_like_nodemailer() {
		assert_eq!(
			first(r#""Test User" <t@x.example>"#),
			("t@x.example".into(), "Test User".into())
		);
		assert_eq!(first("a@b.example"), ("a@b.example".into(), String::new()));
		assert_eq!(
			first(r#""Smith, John" <john@example.com>"#),
			("john@example.com".into(), "Smith, John".into())
		);
		assert_eq!(
			first("Smith, John <john@example.com>"),
			("john@example.com".into(), "Smith, John".into())
		);
		assert_eq!(
			first("=?UTF-8?B?w4lsb2RpZQ==?= <e@x.com>"),
			("e@x.com".into(), "Élodie".into())
		);
		assert_eq!(
			first("<broken@@example.com>"),
			("broken@@example.com".into(), String::new())
		);
		assert_eq!(
			first("Bob bob@x.example (comment)"),
			("bob@x.example".into(), "Bob".into())
		);
		let groups = parse("undisclosed-recipients:;");
		assert_eq!(groups[0].name, "undisclosed-recipients");
		assert_eq!(groups[0].address, None);
	}
}
