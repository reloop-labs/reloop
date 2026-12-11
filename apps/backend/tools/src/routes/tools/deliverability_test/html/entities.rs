//! HTML5 named character references (`entities.txt`, generated from the
//! `he` package the TS dependencies use): decoding for the HTML parser and
//! `he.encode({ useNamedReferences: true })` for text-to-HTML.

use std::{
	collections::{HashMap, HashSet},
	sync::LazyLock,
};

pub struct Entities {
	/// `name` (without `;`) → replacement.
	pub decode: HashMap<&'static str, String>,
	/// Names that may also appear without the `;` in text.
	pub legacy: HashSet<&'static str>,
	/// One character → its named reference.
	pub encode_one: HashMap<char, &'static str>,
	/// Two-character sequences with a named reference (`he` tries these first).
	pub encode_two: HashMap<(char, char), &'static str>,
	pub longest_name: usize,
}

fn chars_of(code_points: &str) -> Vec<char> {
	code_points
		.split(',')
		.filter_map(|hex| u32::from_str_radix(hex, 16).ok())
		.filter_map(char::from_u32)
		.collect()
}

pub static ENTITIES: LazyLock<Entities> = LazyLock::new(|| {
	let mut table = Entities {
		decode: HashMap::new(),
		legacy: HashSet::new(),
		encode_one: HashMap::new(),
		encode_two: HashMap::new(),
		longest_name: 0,
	};
	for line in include_str!("entities.txt").lines() {
		let mut fields = line.split(' ');
		match (fields.next(), fields.next(), fields.next()) {
			(Some("D"), Some(name), Some(points)) => {
				table.longest_name = table.longest_name.max(name.len());
				table
					.decode
					.insert(name, chars_of(points).into_iter().collect());
			}
			(Some("L"), Some(name), None) => {
				table.legacy.insert(name);
			}
			(Some("E"), Some(points), Some(name)) => match chars_of(points).as_slice() {
				[one] => {
					table.encode_one.insert(*one, name);
				}
				[first, second] => {
					table.encode_two.insert((*first, *second), name);
				}
				_ => {}
			},
			_ => {}
		}
	}
	table
});

/// `entities`' `replaceCodePoint` + `fromCodePoint` for `&#…;`.
pub fn numeric(code: u64) -> char {
	let code = match code {
		0 => 0xfffd,
		0xd800..=0xdfff => 0xfffd,
		c if c > 0x10ffff => 0xfffd,
		0x80 => 0x20ac,
		0x82 => 0x201a,
		0x83 => 0x0192,
		0x84 => 0x201e,
		0x85 => 0x2026,
		0x86 => 0x2020,
		0x87 => 0x2021,
		0x88 => 0x02c6,
		0x89 => 0x2030,
		0x8a => 0x0160,
		0x8b => 0x2039,
		0x8c => 0x0152,
		0x8e => 0x017d,
		0x91 => 0x2018,
		0x92 => 0x2019,
		0x93 => 0x201c,
		0x94 => 0x201d,
		0x95 => 0x2022,
		0x96 => 0x2013,
		0x97 => 0x2014,
		0x98 => 0x02dc,
		0x99 => 0x2122,
		0x9a => 0x0161,
		0x9b => 0x203a,
		0x9c => 0x0153,
		0x9e => 0x017e,
		0x9f => 0x0178,
		c => c,
	};
	char::from_u32(code as u32).unwrap_or('\u{fffd}')
}

fn hex_escape(code: u32) -> String {
	format!("&#x{code:X};")
}

/// `he.encode(s, { useNamedReferences })`: `"&'<>\`` always, then (named
/// mode) characters with a named reference, then astral and non-printable
/// characters as hex escapes. ASCII newlines stay.
pub fn he_encode(input: &str, named: bool) -> String {
	let table = &*ENTITIES;
	let chars: Vec<char> = input.chars().collect();
	let mut out = String::with_capacity(input.len() + 16);
	let mut i = 0;
	while i < chars.len() {
		let c = chars[i];
		if matches!(c, '"' | '&' | '\'' | '<' | '>' | '`') {
			if named {
				let name = table.encode_one.get(&c).copied().unwrap_or("amp");
				// `&gt;` / `&lt;` + U+20D2 shorten to `&nvgt;` / `&nvlt;`.
				if matches!(c, '<' | '>') && chars.get(i + 1) == Some(&'\u{20d2}') {
					out.push_str(if c == '<' { "&nvlt;" } else { "&nvgt;" });
					i += 2;
					continue;
				}
				out.push('&');
				out.push_str(name);
				out.push(';');
			} else {
				out.push_str(&hex_escape(c as u32));
			}
			i += 1;
			continue;
		}
		if named {
			if let Some(next) = chars.get(i + 1)
				&& let Some(name) = table.encode_two.get(&(c, *next))
			{
				out.push('&');
				out.push_str(name);
				out.push(';');
				i += 2;
				continue;
			}
			if !c.is_ascii()
				&& let Some(name) = table.encode_one.get(&c)
			{
				out.push('&');
				out.push_str(name);
				out.push(';');
				i += 1;
				continue;
			}
		}
		let code = c as u32;
		let printable = matches!(code, 0x00 | 0x0a | 0x0d | 0x20..=0x7e)
			|| matches!(code, 0x80 | 0x82..=0x8c | 0x8e | 0x91..=0x9c | 0x9e | 0x9f);
		if code > 0xffff || !printable {
			out.push_str(&hex_escape(code));
		} else {
			out.push(c);
		}
		i += 1;
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn tables_load() {
		assert_eq!(ENTITIES.decode.get("amp").map(String::as_str), Some("&"));
		assert!(ENTITIES.legacy.contains("copy"));
		assert!(!ENTITIES.legacy.contains("rsquo"));
		assert_eq!(numeric(0x80), '€');
		assert_eq!(numeric(0x110000), '\u{fffd}');
	}

	#[test]
	fn encodes_like_he() {
		assert_eq!(
			he_encode("a<b & 'c' é 😀\u{1}", true),
			"a&lt;b &amp; &apos;c&apos; &eacute; &#x1F600;&#x1;"
		);
		assert_eq!(he_encode("<\"x\">", false), "&#x3C;&#x22;x&#x22;&#x3E;");
	}
}
