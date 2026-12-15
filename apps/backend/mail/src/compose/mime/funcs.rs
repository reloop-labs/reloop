//! nodemailer 6.9.7 `lib/mime-funcs`, `lib/qp`, `lib/base64` and
//! `lib/mime-funcs/mime-types`, plus `punycode.toASCII` (punycode 2.3.1).
//! Where JS measured or sliced strings in UTF-16 units, so does this.

use std::{collections::HashMap, sync::LazyLock};

use base64::{Engine, engine::general_purpose::STANDARD};

use crate::js::{is_js_whitespace, js_trim};

// ─── JS string helpers ───────────────────────────────────────────────────

/// `Buffer.from(units, "utf-8")`: lone surrogates become U+FFFD.
pub fn utf8_of_units(units: &[u16]) -> Vec<u8> {
	char::decode_utf16(units.iter().copied())
		.map(|c| c.unwrap_or('\u{FFFD}'))
		.collect::<String>()
		.into_bytes()
}

fn is_js_space_unit(u: u16) -> bool {
	char::from_u32(u32::from(u)).is_some_and(is_js_whitespace)
}

// ─── mime-funcs ──────────────────────────────────────────────────────────

/// `isPlainText(value, isParam)`: only printable 7-bit characters (and no
/// `"` in a parameter).
pub fn is_plain_text(value: &str, is_param: bool) -> bool {
	!value.chars().any(|c| {
		matches!(c, '\x00'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f')
			|| c as u32 >= 0x80
			|| (is_param && c == '"')
	})
}

/// `hasLongerLines(str, lineLength)`.
pub fn has_longer_lines(value: &str, line_length: usize) -> bool {
	if value.encode_utf16().count() > 128 * 1024 {
		// do not test strings longer than 128kB
		return true;
	}
	value
		.split(['\n', '\r', '\u{2028}', '\u{2029}'])
		.any(|line| line.encode_utf16().count() > line_length)
}

/// `qp.encode(buffer)`.
pub fn qp_encode(buffer: &[u8]) -> String {
	let mut result = String::with_capacity(buffer.len());
	let len = buffer.len();
	for (i, &ord) in buffer.iter().enumerate() {
		let allowed = matches!(ord, 0x09 | 0x0a | 0x0d | 0x20..=0x3c | 0x3e..=0x7e);
		let trailing_ws = (ord == 0x20 || ord == 0x09)
			&& (i == len - 1 || buffer[i + 1] == 0x0a || buffer[i + 1] == 0x0d);
		if allowed && !trailing_ws {
			result.push(ord as char);
			continue;
		}
		result.push_str(&format!("={ord:02X}"));
	}
	result
}

fn is_hex(b: u8) -> bool {
	b.is_ascii_hexdigit()
}

/// The length of a trailing `=` + `0..=max` hex digits (`/[=][\da-f]{0,max}$/i`).
fn trailing_escape(line: &[u8], max: usize) -> Option<usize> {
	let eq = line.iter().rposition(|b| *b == b'=')?;
	let tail = &line[eq + 1..];
	(tail.len() <= max && tail.iter().all(|b| is_hex(*b))).then_some(line.len() - eq)
}

/// `qp.wrap(str, lineLength)`: soft line breaks (`=\r\n`) for a
/// quoted-printable string (ASCII).
pub fn qp_wrap(input: &str, line_length: usize) -> String {
	let s = input.as_bytes();
	let len = s.len();
	if len <= line_length {
		return input.to_string();
	}
	let line_margin = line_length / 3;
	let mut pos = 0;
	let mut result: Vec<u8> = Vec::with_capacity(len + len / line_length * 3);
	while pos < len {
		let mut line: &[u8] = &s[pos..(pos + line_length).min(len)];
		if let Some(idx) = line.windows(2).position(|w| w == b"\r\n") {
			line = &line[..idx + 2];
			result.extend_from_slice(line);
			pos += line.len();
			continue;
		}
		let tail_start = line.len().saturating_sub(line_margin);
		let tail = &line[tail_start..];
		if line.last() == Some(&b'\n') {
			result.extend_from_slice(line);
			pos += line.len();
			continue;
		} else if let Some(nl) = tail.iter().rposition(|b| *b == b'\n')
			&& !tail[nl + 1..].contains(&b'\r')
		{
			// truncate to nearest line break
			let match_len = tail.len() - nl;
			line = &line[..line.len() - (match_len - 1)];
			result.extend_from_slice(line);
			pos += line.len();
			continue;
		} else if line.len() > line_length - line_margin
			&& let Some(sp) = tail
				.iter()
				.rposition(|b| matches!(b, b' ' | b'\t' | b'.' | b',' | b'!' | b'?'))
		{
			// truncate to nearest space
			let match_len = tail.len() - sp;
			line = &line[..line.len() - (match_len - 1)];
		} else if trailing_escape(line, 2).is_some() {
			// push incomplete encoding sequences to the next line
			if let Some(cut) = trailing_escape(line, 1) {
				line = &line[..line.len() - cut];
			}
			// ensure that utf-8 sequences are not split
			while line.len() > 3 && line.len() < len - pos && !is_only_escapes(line) {
				let n = line.len();
				if !(line[n - 3] == b'=' && is_hex(line[n - 2]) && is_hex(line[n - 1])) {
					break;
				}
				let code =
					u8::from_str_radix(std::str::from_utf8(&line[n - 2..]).unwrap_or("0"), 16)
						.unwrap_or(0);
				if code < 128 {
					break;
				}
				line = &line[..n - 3];
				if code >= 0xc0 {
					break;
				}
			}
		}

		let mut owned = line.to_vec();
		if pos + line.len() < len && line.last() != Some(&b'\n') {
			let n = owned.len();
			if n == line_length
				&& n >= 3
				&& owned[n - 3] == b'='
				&& is_hex(owned[n - 2])
				&& is_hex(owned[n - 1])
			{
				owned.truncate(n - 3);
			} else if n == line_length {
				owned.truncate(n - 1);
			}
			pos += owned.len();
			owned.extend_from_slice(b"=\r\n");
		} else {
			pos += owned.len();
		}
		result.extend_from_slice(&owned);
	}
	String::from_utf8_lossy(&result).into_owned()
}

/// `/^(?:=[\da-f]{2}){1,4}$/i`.
fn is_only_escapes(line: &[u8]) -> bool {
	line.len().is_multiple_of(3)
		&& (1..=4).contains(&(line.len() / 3))
		&& line
			.chunks(3)
			.all(|c| c[0] == b'=' && is_hex(c[1]) && is_hex(c[2]))
}

/// `base64.wrap(str, 76)`: lines of 76 joined with CRLF.
pub fn base64_wrap(input: &str, line_length: usize) -> String {
	if input.len() <= line_length {
		return input.to_string();
	}
	input
		.as_bytes()
		.chunks(line_length)
		.map(|c| std::str::from_utf8(c).unwrap_or(""))
		.collect::<Vec<_>>()
		.join("\r\n")
}

/// `base64.encode`.
pub fn base64_encode(bytes: &[u8]) -> String {
	STANDARD.encode(bytes)
}

/// `splitMimeEncodedString(str, maxlen)` (ASCII input).
pub fn split_mime_encoded_string(input: &str, maxlen: usize) -> Vec<String> {
	let maxlen = maxlen.max(12);
	let mut s = input.as_bytes();
	let mut lines = Vec::new();
	while !s.is_empty() {
		let mut cur = &s[..maxlen.min(s.len())];
		// move incomplete escaped char back to main
		if let Some(cut) = trailing_escape(cur, 1) {
			cur = &cur[..cur.len() - cut];
		}
		loop {
			// check if not middle of a unicode char sequence
			let rest = &s[cur.len()..];
			if rest.len() >= 3 && rest[0] == b'=' && is_hex(rest[1]) && is_hex(rest[2]) {
				let chr = u8::from_str_radix(std::str::from_utf8(&rest[1..3]).unwrap_or("0"), 16)
					.unwrap_or(0);
				// invalid sequence, move one char back and recheck
				if chr < 0xc2 && chr > 0x7f && !cur.is_empty() {
					cur = &cur[..cur.len().saturating_sub(3)];
					continue;
				}
			}
			break;
		}
		if cur.is_empty() {
			// JS would spin forever here; take what is left of the limit.
			cur = &s[..maxlen.min(s.len())];
		}
		lines.push(String::from_utf8_lossy(cur).into_owned());
		s = &s[cur.len()..];
	}
	lines
}

/// `encodeWord(data, mimeWordEncoding, maxLength)`: an RFC 2047 UTF-8
/// encoded word (split into several when longer than `max_length`).
pub fn encode_word(data: &str, mime_word_encoding: char, max_length: usize) -> String {
	let encoding = mime_word_encoding.to_ascii_uppercase();
	let to_charset = "UTF-8";
	let mut max_length = max_length;
	if max_length > 0 && max_length > 7 + to_charset.len() {
		max_length -= 7 + to_charset.len();
	}

	let mut encoded = String::new();
	if encoding == 'Q' {
		// https://tools.ietf.org/html/rfc2047#section-5 rule (3)
		for chr in qp_encode(data.as_bytes()).chars() {
			if chr.is_ascii_alphanumeric() || matches!(chr, '!' | '*' | '+' | '-' | '/' | '=') {
				encoded.push(chr);
			} else if chr == ' ' {
				encoded.push('_');
			} else {
				encoded.push_str(&format!("={:02X}", chr as u32));
			}
		}
	} else {
		max_length = if max_length > 0 {
			3.max((max_length - max_length % 4) / 4 * 3)
		} else {
			0
		};
	}

	let measured = if encoding == 'Q' {
		encoded.len()
	} else {
		base64_encode(data.as_bytes()).len()
	};
	if max_length > 0 && measured > max_length {
		if encoding == 'Q' {
			encoded = split_mime_encoded_string(&encoded, max_length)
				.join(&format!("?= =?{to_charset}?{encoding}?"));
		} else {
			// RFC 2047 6.3 (2): an encoded-word holds whole characters.
			// nodemailer walks UTF-16 units and only keeps 🀄-🧿 pairs
			// (high surrogates D83C-D83E) together.
			let units: Vec<u16> = data.encode_utf16().collect();
			let mut parts: Vec<String> = Vec::new();
			let mut lpart: Vec<u16> = Vec::new();
			let mut i = 0;
			while i < units.len() {
				let mut chr = vec![units[i]];
				if matches!(units[i], 0xD83C..=0xD83E) && i < units.len() - 1 {
					i += 1;
					chr.push(units[i]);
				}
				let mut candidate = lpart.clone();
				candidate.extend_from_slice(&chr);
				if utf8_of_units(&candidate).len() <= max_length || i == 0 {
					lpart = candidate;
				} else {
					parts.push(base64_encode(&utf8_of_units(&lpart)));
					lpart = chr;
				}
				i += 1;
			}
			if !lpart.is_empty() {
				parts.push(base64_encode(&utf8_of_units(&lpart)));
			}
			encoded = if parts.len() > 1 {
				parts.join(&format!("?= =?{to_charset}?{encoding}?"))
			} else {
				parts.concat()
			};
		}
	} else if encoding == 'B' {
		encoded = base64_encode(data.as_bytes());
	}

	let close = if encoded.ends_with("?=") { "" } else { "?=" };
	format!("=?{to_charset}?{encoding}?{encoded}{close}")
}

/// `encodeWords(value, mimeWordEncoding, maxLength, encodeAll = true)`:
/// the value as is, or (when it holds a `"` or non-ASCII) entirely encoded.
pub fn encode_words(value: &str, mime_word_encoding: char, max_length: usize) -> String {
	if !value.chars().any(|c| c == '"' || c as u32 >= 0x80) {
		return value.to_string();
	}
	encode_word(value, mime_word_encoding, max_length)
}

/// `_getTextEncoding(value)` without a configured `textEncoding`: `Q` when
/// Latin letters outnumber binary/non-Latin UTF-16 units, else `B`.
pub fn text_encoding(value: &str) -> char {
	let mut non_latin = 0;
	let mut latin = 0;
	for unit in value.encode_utf16() {
		if matches!(unit, 0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F | 0x80..=0xFFFF) {
			non_latin += 1;
		} else if (unit as u8).is_ascii_alphabetic() && unit < 0x80 {
			latin += 1;
		}
	}
	if non_latin < latin { 'Q' } else { 'B' }
}

/// A parsed structured header value (`parseHeaderValue`): parameters keep
/// the JS object's key order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Structured {
	pub value: String,
	pub params: Vec<(String, String)>,
}

impl Structured {
	pub fn set(&mut self, key: &str, value: String) {
		match self.params.iter_mut().find(|(k, _)| k == key) {
			Some(entry) => entry.1 = value,
			None => self.params.push((key.to_string(), value)),
		}
	}

	pub fn get(&self, key: &str) -> Option<&str> {
		self.params
			.iter()
			.find(|(k, _)| k == key)
			.map(|(_, v)| v.as_str())
	}
}

#[derive(Debug, Clone)]
enum Param {
	Str(String),
	/// An RFC 2231 continuation being assembled.
	Cont {
		charset: Option<String>,
		values: std::collections::BTreeMap<usize, String>,
	},
}

/// `parseHeaderValue(str)`.
pub fn parse_header_value(input: &str) -> Structured {
	let mut value_out = String::new();
	let mut params: Vec<(String, Param)> = Vec::new();
	let set = |params: &mut Vec<(String, Param)>, key: String, value: Param| match params
		.iter_mut()
		.find(|(k, _)| *k == key)
	{
		Some(entry) => entry.1 = value,
		None => params.push((key, value)),
	};

	let mut key: Option<String> = None;
	let mut value = String::new();
	let mut in_key = false;
	let mut quote: Option<char> = None;
	let mut escaped = false;
	for chr in input.chars() {
		if in_key {
			if chr == '=' {
				key = Some(js_trim(&value).to_lowercase());
				in_key = false;
				value.clear();
				continue;
			}
			value.push(chr);
		} else {
			if escaped {
				value.push(chr);
			} else if chr == '\\' {
				escaped = true;
				continue;
			} else if quote == Some(chr) {
				quote = None;
			} else if quote.is_none() && chr == '"' {
				quote = Some(chr);
			} else if quote.is_none() && chr == ';' {
				match &key {
					None => value_out = js_trim(&value).to_string(),
					Some(k) => set(
						&mut params,
						k.clone(),
						Param::Str(js_trim(&value).to_string()),
					),
				}
				in_key = true;
				value.clear();
			} else {
				value.push(chr);
			}
			escaped = false;
		}
	}
	if !in_key {
		match &key {
			None => value_out = js_trim(&value).to_string(),
			Some(k) => set(
				&mut params,
				k.clone(),
				Param::Str(js_trim(&value).to_string()),
			),
		}
	} else if !js_trim(&value).is_empty() {
		set(
			&mut params,
			js_trim(&value).to_lowercase(),
			Param::Str(String::new()),
		);
	}

	// Parameter value continuations (RFC 2231 section 3): collect.
	let keys: Vec<String> = params.iter().map(|(k, _)| k.clone()).collect();
	for key in keys {
		let Some((actual_key, nr, marker_encoded)) = continuation(&key) else {
			continue;
		};
		let Some(Param::Str(mut value)) = params
			.iter()
			.find(|(k, _)| *k == key)
			.map(|(_, v)| v.clone())
		else {
			continue;
		};
		if !matches!(
			params
				.iter()
				.find(|(k, _)| *k == actual_key)
				.map(|(_, v)| v),
			Some(Param::Cont { .. })
		) {
			set(
				&mut params,
				actual_key.clone(),
				Param::Cont {
					charset: None,
					values: Default::default(),
				},
			);
		}
		let mut new_charset = None;
		if nr == 0
			&& marker_encoded
			&& let Some((charset, rest)) = split_charset(&value)
		{
			new_charset = Some(if charset.is_empty() {
				"iso-8859-1".to_string()
			} else {
				charset
			});
			value = rest;
		}
		if let Some((_, Param::Cont { charset, values })) =
			params.iter_mut().find(|(k, _)| *k == actual_key)
		{
			if new_charset.is_some() {
				*charset = new_charset;
			}
			values.insert(nr, value);
		}
		params.retain(|(k, _)| *k != key);
	}

	// Concatenate split RFC 2231 strings, encoded ones as encoded words.
	let params = params
		.into_iter()
		.map(|(k, v)| {
			let v = match v {
				Param::Str(s) => s,
				Param::Cont { charset, values } => {
					let joined: String = values.into_values().collect();
					match charset {
						Some(charset) => {
							let mut fixed = String::new();
							for c in joined.chars() {
								match c {
									' ' => fixed.push('_'),
									'=' | '?' | '_' => {
										fixed.push_str(&format!("%{:02x}", c as u32))
									}
									c if is_js_whitespace(c) => {
										fixed.push_str(&format!("%{:02x}", c as u32))
									}
									c => fixed.push(c),
								}
							}
							format!("=?{charset}?Q?{}?=", fixed.replace('%', "="))
						}
						None => joined,
					}
				}
			};
			(k, v)
		})
		.collect();
	Structured {
		value: value_out,
		params,
	}
}

/// `key.match(/(\*(\d+)|\*(\d+)\*|\*)$/)`: `(actualKey, nr, endsWithStar)`.
fn continuation(key: &str) -> Option<(String, usize, bool)> {
	let bytes = key.as_bytes();
	if !key.ends_with('*') {
		// `*<digits>` at the end.
		let digits = bytes
			.iter()
			.rev()
			.take_while(|b| b.is_ascii_digit())
			.count();
		if digits == 0 || bytes.len() <= digits || bytes[bytes.len() - digits - 1] != b'*' {
			return None;
		}
		let start = bytes.len() - digits - 1;
		let nr = key[start + 1..].parse::<f64>().unwrap_or(0.0);
		return Some((key[..start].to_string(), js_nr(nr), false));
	}
	// The regex tries `\*(\d+)` at each position first, so the leftmost
	// `*` that starts a match wins: `*<digits>*` or a bare `*`.
	let without = &key[..key.len() - 1];
	let digits = without
		.bytes()
		.rev()
		.take_while(|b| b.is_ascii_digit())
		.count();
	if digits > 0
		&& without.len() > digits
		&& without.as_bytes()[without.len() - digits - 1] == b'*'
	{
		let start = without.len() - digits - 1;
		let nr = without[start + 1..].parse::<f64>().unwrap_or(0.0);
		return Some((key[..start].to_string(), js_nr(nr), true));
	}
	Some((without.to_string(), 0, true))
}

/// `Number(x) || 0` for a digit string.
fn js_nr(value: f64) -> usize {
	if value.is_finite() && value > 0.0 {
		value as usize
	} else {
		0
	}
}

/// `value.match(/^([^']*)'[^']*'(.*)$/)`.
fn split_charset(value: &str) -> Option<(String, String)> {
	let first = value.find('\'')?;
	let rest = &value[first + 1..];
	let second = rest.find('\'')?;
	let tail = &rest[second + 1..];
	// `.` does not match line terminators.
	if tail.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
		return None;
	}
	Some((value[..first].to_string(), tail.to_string()))
}

/// `/[\s'"\\;:/=(),<>@[\]?]|^-/` (with `'` only where nodemailer listed it).
fn needs_quotes(value: &str, with_apostrophe: bool) -> bool {
	value.starts_with('-')
		|| value.chars().any(|c| {
			is_js_whitespace(c)
				|| matches!(
					c,
					'"' | '\\'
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
				|| (with_apostrophe && c == '\'')
		})
}

/// `JSON.stringify(string)`.
fn json_string(value: &str) -> String {
	serde_json::to_string(value).unwrap_or_default()
}

/// `buildHeaderValue(structured)`.
pub fn build_header_value(structured: &Structured) -> String {
	let mut params_array = Vec::new();
	for (param, value) in &structured.params {
		if !is_plain_text(value, true) || value.encode_utf16().count() >= 75 {
			for (key, encoded) in build_header_param(param, value, 50) {
				let special = encoded.chars().any(|c| {
					is_js_whitespace(c)
						|| matches!(
							c,
							'"' | '\\'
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
				}) || encoded.starts_with(['-', '\''])
					|| encoded.ends_with('\'');
				if !special || key.ends_with('*') {
					params_array.push(format!("{key}={encoded}"));
				} else {
					params_array.push(format!("{key}={}", json_string(&encoded)));
				}
			}
		} else if needs_quotes(value, true) {
			params_array.push(format!("{param}={}", json_string(value)));
		} else {
			params_array.push(format!("{param}={value}"));
		}
	}
	if params_array.is_empty() {
		structured.value.clone()
	} else {
		format!("{}; {}", structured.value, params_array.join("; "))
	}
}

/// `encodeURICharComponent(chr)` for one UTF-16 unit.
fn encode_uri_char_component(unit: u32) -> String {
	let mut ord = format!("{unit:X}");
	if ord.len() % 2 == 1 {
		ord.insert(0, '0');
	}
	ord.as_bytes()
		.chunks(2)
		.map(|c| format!("%{}", std::str::from_utf8(c).unwrap_or("")))
		.collect()
}

/// `safeEncodeURIComponent(str)`: `encodeURIComponent`, plus `*'()` (and
/// the other characters nodemailer lists) percent-encoded.
pub fn safe_encode_uri_component(value: &str) -> String {
	let mut out = String::new();
	for c in value.chars() {
		if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '!' | '~') {
			out.push(c);
		} else if c.is_ascii() {
			out.push_str(&encode_uri_char_component(c as u32));
		} else {
			let mut buf = [0u8; 4];
			for b in c.encode_utf8(&mut buf).bytes() {
				out.push_str(&format!("%{b:02X}"));
			}
		}
	}
	out
}

/// `buildHeaderParam(key, data, maxLength)`: RFC 2231 parameter value
/// continuations, `(key, value)` pairs.
pub fn build_header_param(key: &str, data: &str, max_length: usize) -> Vec<(String, String)> {
	struct Item {
		line: String,
		encoded: bool,
	}
	let max_length = if max_length == 0 { 50 } else { max_length };
	let mut list: Vec<Item> = Vec::new();

	if is_plain_text(data, true) {
		// check if conversion is even needed
		if data.len() <= max_length {
			return vec![(key.to_string(), data.to_string())];
		}
		// `encodedStr.replace(/.{maxLength}/g, push)`: runs of `max_length`
		// characters that are not line terminators.
		let mut rest = String::new();
		let mut run = String::new();
		for c in data.chars() {
			if matches!(c, '\n' | '\r') {
				rest.push_str(&run);
				run.clear();
				rest.push(c);
				continue;
			}
			run.push(c);
			if run.len() == max_length {
				list.push(Item {
					line: std::mem::take(&mut run),
					encoded: false,
				});
			}
		}
		rest.push_str(&run);
		if !rest.is_empty() {
			list.push(Item {
				line: rest,
				encoded: false,
			});
		}
	} else {
		let chars: Vec<char> = data.chars().collect();
		let original = |i: usize| chars[i].to_string();
		// The first line holds the charset and language and is encoded
		// even without unicode in it.
		let mut line = "utf-8''".to_string();
		let mut encoded = true;
		let mut start_pos: isize = 0;
		let mut i: isize = 0;
		while (i as usize) < chars.len() {
			let idx = i as usize;
			let mut chr = original(idx);
			if encoded {
				chr = safe_encode_uri_component(&chr);
			} else {
				chr = if chr == " " {
					chr
				} else {
					safe_encode_uri_component(&chr)
				};
				// A line only needs encoding once it holds a unicode or
				// special character; then it starts over, all encoded.
				if chr != original(idx) {
					if (safe_encode_uri_component(&line) + &chr).len() >= max_length {
						list.push(Item {
							line: std::mem::take(&mut line),
							encoded,
						});
						start_pos = i - 1;
					} else {
						encoded = true;
						i = start_pos + 1;
						line.clear();
						continue;
					}
				}
			}

			// if the line is already too long, push it and start a new one
			if (line.clone() + &chr).len() >= max_length {
				list.push(Item {
					line: std::mem::take(&mut line),
					encoded,
				});
				chr = if original(idx) == " " {
					" ".to_string()
				} else {
					safe_encode_uri_component(&original(idx))
				};
				line = chr.clone();
				if chr == original(idx) {
					encoded = false;
					start_pos = i - 1;
				} else {
					encoded = true;
				}
			} else {
				line.push_str(&chr);
			}
			i += 1;
		}
		if !line.is_empty() {
			list.push(Item { line, encoded });
		}
	}

	list.into_iter()
		.enumerate()
		.map(|(i, item)| {
			// encoded lines: {name}*{part}*, unencoded lines: {name}*{part}
			let star = if item.encoded { "*" } else { "" };
			(format!("{key}*{i}{star}"), item.line)
		})
		.collect()
}

/// `foldLines(str, lineLength)` (header folding, `afterSpace` false), on
/// UTF-16 units.
pub fn fold_lines(input: &str, line_length: usize) -> String {
	let s: Vec<u16> = input.encode_utf16().collect();
	let len = s.len();
	let mut pos = 0;
	let mut result: Vec<u16> = Vec::with_capacity(len + len / line_length * 2);
	let crlf: [u16; 2] = [b'\r' as u16, b'\n' as u16];
	let is_nl = |u: u16| u == b'\n' as u16 || u == b'\r' as u16;
	while pos < len {
		let mut line: Vec<u16> = s[pos..(pos + line_length).min(len)].to_vec();
		if line.len() < line_length {
			result.extend_from_slice(&line);
			break;
		}
		// `/^[^\n\r]*(\r?\n|\r)/`
		if let Some(nl) = line.iter().position(|u| is_nl(*u)) {
			let mut end = nl + 1;
			if line[nl] == b'\r' as u16 && line.get(nl + 1) == Some(&(b'\n' as u16)) {
				end += 1;
			}
			result.extend_from_slice(&line[..end]);
			pos += end;
			continue;
		}
		// `/(\s+)[^\s]*$/`: the last run of white space and what follows it.
		let last_space = line.iter().rposition(|u| is_js_space_unit(*u));
		let match_start = last_space.map(|end| {
			let mut start = end;
			while start > 0 && is_js_space_unit(line[start - 1]) {
				start -= 1;
			}
			start
		});
		if let Some(start) = match_start.filter(|start| line.len() - start < line.len()) {
			line.truncate(start);
		} else {
			// `/^[^\s]+(\s*)/` on what follows the line: extend to the end
			// of the word (without the white space after it).
			let rest = &s[pos + line.len()..];
			let word = rest.iter().take_while(|u| !is_js_space_unit(**u)).count();
			if word > 0 {
				line.extend_from_slice(&rest[..word]);
			}
		}
		result.extend_from_slice(&line);
		pos += line.len();
		if pos < len {
			result.extend_from_slice(&crlf);
		}
	}
	String::from_utf16_lossy(&result)
}

// ─── mime-types ──────────────────────────────────────────────────────────

struct MimeTypes {
	/// type → first extension.
	extension_of: HashMap<&'static str, &'static str>,
	/// extension → first type.
	type_of: HashMap<&'static str, &'static str>,
}

static MIME_TYPES: LazyLock<MimeTypes> = LazyLock::new(|| {
	let mut table = MimeTypes {
		extension_of: HashMap::new(),
		type_of: HashMap::new(),
	};
	for line in include_str!("types.txt").lines() {
		let mut parts = line.split(' ');
		match (parts.next(), parts.next(), parts.next()) {
			(Some("T"), Some(mime), Some(ext)) => {
				table.extension_of.insert(mime, ext);
			}
			(Some("E"), Some(ext), Some(mime)) => {
				table.type_of.insert(ext, mime);
			}
			_ => {}
		}
	}
	table
});

/// `detectMimeType(filename)`.
pub fn detect_mime_type(filename: &str) -> String {
	if filename.is_empty() {
		return "application/octet-stream".into();
	}
	// `path.parse(filename)`: the extension of the last path segment, or
	// its name when it has none.
	let base = filename.rsplit('/').next().unwrap_or(filename);
	let (name, ext) = match base.rfind('.') {
		Some(dot) if dot > 0 => (&base[..dot], &base[dot + 1..]),
		_ => (base, ""),
	};
	let candidate = if ext.is_empty() { name } else { ext };
	let extension = js_trim(candidate.split('?').next().unwrap_or("")).to_lowercase();
	MIME_TYPES
		.type_of
		.get(extension.as_str())
		.map_or("application/octet-stream".into(), |t| t.to_string())
}

/// `detectExtension(mimeType)`.
pub fn detect_extension(mime_type: &str) -> String {
	if mime_type.is_empty() {
		return "bin".into();
	}
	let lower = js_trim(mime_type).to_lowercase();
	let mut parts = lower.split('/');
	let root = js_trim(parts.next().unwrap_or(""));
	let sub = js_trim(&parts.collect::<Vec<_>>().join("/")).to_string();
	if let Some(ext) = MIME_TYPES
		.extension_of
		.get(format!("{root}/{sub}").as_str())
	{
		return ext.to_string();
	}
	if root == "text" { "txt" } else { "bin" }.into()
}

// ─── punycode ────────────────────────────────────────────────────────────

/// `punycode.encode(label)` (RFC 3492).
fn punycode_encode(input: &str) -> String {
	const BASE: u32 = 36;
	const T_MIN: u32 = 1;
	const T_MAX: u32 = 26;
	const SKEW: u32 = 38;
	const DAMP: u32 = 700;
	let adapt = |mut delta: u32, num_points: u32, first: bool| {
		delta = if first { delta / DAMP } else { delta / 2 };
		delta += delta / num_points;
		let mut k = 0;
		while delta > ((BASE - T_MIN) * T_MAX) / 2 {
			delta /= BASE - T_MIN;
			k += BASE;
		}
		k + (BASE - T_MIN + 1) * delta / (delta + SKEW)
	};
	let digit = |d: u32| -> char {
		if d < 26 {
			(b'a' + d as u8) as char
		} else {
			(b'0' + (d - 26) as u8) as char
		}
	};
	let input: Vec<u32> = input.chars().map(|c| c as u32).collect();
	let mut output: String = input
		.iter()
		.filter(|c| **c < 0x80)
		.map(|c| char::from_u32(*c).unwrap_or('?'))
		.collect();
	let basic_length = output.len() as u32;
	let mut handled = basic_length;
	if basic_length > 0 {
		output.push('-');
	}
	let mut n: u32 = 0x80;
	let mut delta: u32 = 0;
	let mut bias: u32 = 72;
	while (handled as usize) < input.len() {
		let m = input.iter().copied().filter(|c| *c >= n).min().unwrap_or(n);
		delta = delta.saturating_add((m - n).saturating_mul(handled + 1));
		n = m;
		for &c in &input {
			if c < n {
				delta = delta.saturating_add(1);
			}
			if c == n {
				let mut q = delta;
				let mut k = BASE;
				loop {
					let t = if k <= bias {
						T_MIN
					} else if k >= bias + T_MAX {
						T_MAX
					} else {
						k - bias
					};
					if q < t {
						break;
					}
					output.push(digit(t + (q - t) % (BASE - t)));
					q = (q - t) / (BASE - t);
					k += BASE;
				}
				output.push(digit(q));
				bias = adapt(delta, handled + 1, handled == basic_length);
				delta = 0;
				handled += 1;
			}
		}
		delta += 1;
		n += 1;
	}
	output
}

/// `punycode.toASCII(domain)`: labels with non-ASCII characters become
/// `xn--…`; IDNA separators (`。．｡`) become dots.
pub fn punycode_to_ascii(domain: &str) -> String {
	// `domain.split('@')`: only the first two parts are used.
	let mut parts = domain.split('@');
	let first = parts.next().unwrap_or("");
	let (prefix, domain) = match parts.next() {
		Some(second) => (format!("{first}@"), second),
		None => (String::new(), first),
	};
	let normalized: String = domain
		.chars()
		.map(|c| match c {
			'\u{3002}' | '\u{FF0E}' | '\u{FF61}' => '.',
			c => c,
		})
		.collect();
	let labels: Vec<String> = normalized
		.split('.')
		.map(|label| {
			if label.is_ascii() {
				label.to_string()
			} else {
				format!("xn--{}", punycode_encode(label))
			}
		})
		.collect();
	format!("{prefix}{}", labels.join("."))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn punycode_matches_js() {
		assert_eq!(punycode_to_ascii("jõgeva.ee"), "xn--jgeva-dua.ee");
		assert_eq!(punycode_to_ascii("mañana.com"), "xn--maana-pta.com");
		assert_eq!(punycode_to_ascii("example.com"), "example.com");
		assert_eq!(punycode_to_ascii("例え.テスト"), "xn--r8jz45g.xn--zckzah");
	}

	#[test]
	fn qp_encodes_like_nodemailer() {
		assert_eq!(qp_encode("a=b ".as_bytes()), "a=3Db=20");
		assert_eq!(qp_encode("é\n".as_bytes()), "=C3=A9\n");
		assert_eq!(qp_encode("a \nb".as_bytes()), "a=20\nb");
	}

	#[test]
	fn encode_word_q_and_b() {
		assert_eq!(
			encode_word("Héllo wörld", 'Q', 52),
			"=?UTF-8?Q?H=C3=A9llo_w=C3=B6rld?="
		);
		assert_eq!(encode_word("日本語", 'B', 52), "=?UTF-8?B?5pel5pys6Kqe?=");
		assert_eq!(text_encoding("Héllo"), 'Q');
		assert_eq!(text_encoding("日本語"), 'B');
	}

	#[test]
	fn header_values_round_trip() {
		let parsed = parse_header_value("multipart/related; type=\"text/html\"");
		assert_eq!(parsed.value, "multipart/related");
		assert_eq!(parsed.get("type"), Some("text/html"));
		let mut s = parsed;
		s.set("boundary", "--_NmP-abc-Part_1".into());
		assert_eq!(
			build_header_value(&s),
			"multipart/related; type=\"text/html\"; boundary=\"--_NmP-abc-Part_1\""
		);
		assert_eq!(
			build_header_value(&parse_header_value("text/plain; charset=utf-8")),
			"text/plain; charset=utf-8"
		);
	}

	#[test]
	fn rfc2231_parameters() {
		let mut s = parse_header_value("attachment");
		s.set("filename", "résumé.pdf".into());
		assert_eq!(
			build_header_value(&s),
			"attachment; filename*0*=utf-8''r%C3%A9sum%C3%A9.pdf"
		);
		let continued =
			parse_header_value("attachment; filename*0*=utf-8''r%C3%A9; filename*1*=sum.pdf");
		assert_eq!(
			continued.get("filename"),
			Some("=?utf-8?Q?r=C3=A9sum.pdf?=")
		);
	}

	#[test]
	fn folds_long_header_lines() {
		let line = format!("Subject: {}", "word ".repeat(20));
		let folded = fold_lines(line.trim_end(), 76);
		assert!(folded.split("\r\n").all(|l| l.len() <= 76));
		assert_eq!(folded.replace("\r\n", ""), line.trim_end());
	}

	#[test]
	fn mime_type_tables() {
		assert_eq!(detect_mime_type("a.pdf"), "application/pdf");
		assert_eq!(detect_mime_type("bin"), "application/octet-stream");
		assert_eq!(detect_mime_type("photo.PNG"), "image/png");
		assert_eq!(detect_extension("image/png"), "png");
		assert_eq!(detect_extension("text/x-unknown"), "txt");
		assert_eq!(detect_extension("application/x-unknown"), "bin");
	}

	#[test]
	fn qp_wrap_soft_breaks() {
		let encoded = qp_encode("é".repeat(40).as_bytes());
		let wrapped = qp_wrap(&encoded, 76);
		assert!(wrapped.split("\r\n").all(|l| l.len() <= 76));
		assert_eq!(wrapped.replace("=\r\n", ""), encoded);
		// UTF-8 sequences are never split across lines.
		for line in wrapped.split("=\r\n") {
			assert!(line.starts_with("=C3"));
		}
	}
}
