//! Header handling as mailsplit's `Headers` and libmime do it: header lines
//! are kept as Latin-1 ("binary") strings with their raw folding, values
//! are unfolded on demand, structured values are split into a value and
//! parameters (RFC 2231 continuations included), and RFC 2047 encoded
//! words are decoded with libmime's joining rules.

use std::sync::LazyLock;

use encoding_rs::Encoding;
use regex::Regex;

use super::{
	super::js::{is_ws, latin1, trim},
	content::base64_decode,
};

/// One header line: `key` is the lowercased name, `line` the raw line
/// (Latin-1, folding kept as `\r\n<ws>`).
#[derive(Debug, Clone)]
pub struct HeaderLine {
	pub key: String,
	pub line: String,
}

/// `Headers._parseHeaders`: splits a header block into lines, re-joins
/// folded lines and drops a leading mbox `From ` / `POST ` line.
pub fn parse_lines(block: &[u8]) -> Vec<HeaderLine> {
	let mut end = block.len();
	while end > 0 && matches!(block[end - 1], b'\r' | b'\n') {
		end -= 1;
	}
	let text = latin1(&block[..end]);
	// `.split(/\r?\n/)`
	let mut raw: Vec<String> = text
		.split('\n')
		.map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
		.collect();
	// Walk backwards like the TS, folding continuation lines into the
	// line above. Collected in reverse, then flipped.
	let mut out: Vec<HeaderLine> = Vec::with_capacity(raw.len());
	let mut i = raw.len();
	while i > 0 {
		i -= 1;
		let first = raw[i].chars().next();
		if i > 0 && matches!(first, Some(' ' | '\t')) {
			let continuation = std::mem::take(&mut raw[i]);
			raw[i - 1].push_str("\r\n");
			raw[i - 1].push_str(&continuation);
			continue;
		}
		let line = std::mem::take(&mut raw[i]);
		if i == 0 {
			let lower = line.get(..5).map(str::to_ascii_lowercase);
			if lower.as_deref() == Some("from ") || lower.as_deref() == Some("post ") {
				continue;
			}
		}
		let key = match line.find(':') {
			Some(colon) => normalize_key(&line[..colon]),
			None => String::new(),
		};
		out.push(HeaderLine { key, line });
	}
	out.reverse();
	out
}

/// `_normalizeHeader`: JS `toLowerCase().trim()`.
fn normalize_key(key: &str) -> String {
	trim(&key.to_lowercase()).to_string()
}

/// First line with `key`.
pub fn first<'a>(lines: &'a [HeaderLine], key: &str) -> Option<&'a HeaderLine> {
	lines.iter().find(|line| line.key == key)
}

/// `libmime.decodeHeader(line).value`: unfolded, trimmed, after the first
/// colon (`""` when the line has no `name:`).
pub fn header_value(line: &str) -> String {
	let mut unfolded = String::with_capacity(line.len());
	let mut chars = line.chars().peekable();
	while let Some(c) = chars.next() {
		if c == '\r' || c == '\n' {
			if c == '\r' && chars.peek() == Some(&'\n') {
				chars.next();
			}
			while matches!(chars.peek(), Some(' ' | '\t')) {
				chars.next();
			}
			unfolded.push(' ');
		} else {
			unfolded.push(c);
		}
	}
	let line = trim(&unfolded);
	// `^\s*([^:]+):(.*)$`
	let body = line.trim_start_matches(is_ws);
	match body.find(':') {
		Some(colon) if colon > 0 => trim(&body[colon + 1..]).to_string(),
		_ => String::new(),
	}
}

/// mailsplit `getFirst(key)`: the decoded value of the first such header.
pub fn get_first(lines: &[HeaderLine], key: &str) -> String {
	first(lines, key)
		.map(|line| header_value(&line.line))
		.unwrap_or_default()
}

/// A parsed structured header (`parseHeaderValue`).
#[derive(Debug, Clone, Default)]
pub struct Structured {
	/// `false` in TS until a value is seen.
	pub value: Option<String>,
	/// Insertion order kept (JS object keys).
	pub params: Vec<(String, String)>,
}

impl Structured {
	pub fn param(&self, key: &str) -> Option<&str> {
		self.params
			.iter()
			.find(|(k, _)| k == key)
			.map(|(_, v)| v.as_str())
	}
}

fn set_param(params: &mut Vec<(String, Param)>, key: String, value: Param) {
	if let Some(slot) = params.iter_mut().find(|(k, _)| *k == key) {
		slot.1 = value;
	} else {
		params.push((key, value));
	}
}

#[derive(Debug, Clone)]
enum Param {
	Plain(String),
	Continued {
		charset: Option<String>,
		values: Vec<(f64, String)>,
	},
}

/// `libmime.parseHeaderValue`.
pub fn parse_header_value(input: &str) -> Structured {
	let mut value_out: Option<String> = None;
	let mut params: Vec<(String, Param)> = Vec::new();
	let mut key: Option<String> = None;
	let mut value = String::new();
	let mut in_key = false;
	let mut quote: Option<char> = None;
	let mut escaped = false;

	for chr in input.chars() {
		if in_key {
			if chr == '=' {
				key = Some(trim(&value).to_lowercase());
				in_key = false;
				value.clear();
				continue;
			}
			value.push(chr);
			continue;
		}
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
				None => value_out = Some(trim(&value).to_string()),
				Some(k) => set_param(
					&mut params,
					k.clone(),
					Param::Plain(trim(&value).to_string()),
				),
			}
			in_key = true;
			value.clear();
		} else {
			value.push(chr);
		}
		escaped = false;
	}

	let rest = trim(&value).to_string();
	if !in_key {
		match &key {
			None => value_out = Some(rest),
			Some(k) => set_param(&mut params, k.clone(), Param::Plain(rest)),
		}
	} else if !rest.is_empty() {
		set_param(
			&mut params,
			rest.to_lowercase(),
			Param::Plain(String::new()),
		);
	}

	// RFC 2231 continuations: `name*0*=utf-8''a`, `name*1*=%20b`.
	static CONTINUATION: LazyLock<Regex> =
		LazyLock::new(|| Regex::new(r"\*((\d+)\*?)?$").expect("valid regex"));
	static CHARSET_PREFIX: LazyLock<Regex> =
		LazyLock::new(|| Regex::new(r"^([^']*)'[^']*'((?s).*)$").expect("valid regex"));
	let keys: Vec<String> = params.iter().map(|(k, _)| k.clone()).collect();
	for key in keys {
		let Some(found) = CONTINUATION.captures(&key) else {
			continue;
		};
		let whole = found
			.get(0)
			.map(|m| m.as_str().to_string())
			.unwrap_or_default();
		let actual = key[..found.get(0).map_or(key.len(), |m| m.start())].to_lowercase();
		let nr = found
			.get(2)
			.and_then(|m| m.as_str().parse::<f64>().ok())
			.filter(|n| *n != 0.0)
			.unwrap_or(0.0);
		let current = match params.iter().find(|(k, _)| *k == key) {
			Some((_, Param::Plain(v))) => v.clone(),
			_ => String::new(),
		};
		if !matches!(
			params.iter().find(|(k, _)| *k == actual),
			Some((_, Param::Continued { .. }))
		) {
			set_param(
				&mut params,
				actual.clone(),
				Param::Continued {
					charset: None,
					values: Vec::new(),
				},
			);
		}
		let mut piece = current;
		let mut charset_found = None;
		if nr == 0.0
			&& whole.ends_with('*')
			&& let Some(m) = CHARSET_PREFIX.captures(&piece)
		{
			let cs = m.get(1).map_or("", |c| c.as_str());
			charset_found = Some(if cs.is_empty() {
				"utf-8".to_string()
			} else {
				cs.to_string()
			});
			piece = m.get(2).map_or("", |c| c.as_str()).to_string();
		}
		if let Some((_, Param::Continued { charset, values })) =
			params.iter_mut().find(|(k, _)| *k == actual)
		{
			if charset_found.is_some() {
				*charset = charset_found;
			}
			values.push((nr, piece));
		}
		params.retain(|(k, _)| *k != key);
	}

	let params = params
		.into_iter()
		.map(|(key, param)| {
			let value = match param {
				Param::Plain(v) => v,
				Param::Continued {
					charset,
					mut values,
				} => {
					values
						.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
					let joined: String = values.into_iter().map(|(_, v)| v).collect();
					match charset {
						Some(charset) => {
							let mut encoded = String::new();
							for c in joined.chars() {
								match c {
									' ' => encoded.push('_'),
									'=' | '?' | '_' => {
										encoded.push_str(&format!("={:02x}", c as u32))
									}
									c if is_ws(c) => {
										encoded.push_str(&format!("={:02x}", c as u32 & 0xffff))
									}
									'%' => encoded.push('='),
									c => encoded.push(c),
								}
							}
							decode_words(&format!("=?{charset}?Q?{encoded}?="))
						}
						None => decode_words(&joined),
					}
				}
			};
			(key, value)
		})
		.collect();

	Structured {
		value: value_out,
		params,
	}
}

// ------------------------------------------------------------- charsets --

/// `libcharset.normalizeCharset`: the WHATWG name for a label, after
/// libmime's spelling fixes, else the label uppercased.
pub fn normalize_charset(charset: &str) -> String {
	let lower = charset.to_lowercase();
	let lower = lower.trim();
	if let Some(encoding) = Encoding::for_label_no_replacement(lower.as_bytes()) {
		return encoding.name().to_string();
	}
	static FIXES: LazyLock<[(Regex, &'static str); 5]> = LazyLock::new(|| {
		[
			(Regex::new(r"^utf[-_]?(\d+)").expect("valid"), "utf-$1"),
			(
				Regex::new(r"^(?:us[-_]?)ascii").expect("valid"),
				"windows-1252",
			),
			(
				Regex::new(r"^win(?:dows)?[-_]?(\d+)").expect("valid"),
				"windows-$1",
			),
			(
				Regex::new(r"^(?:latin|iso[-_]?8859)?[-_]?(\d+)").expect("valid"),
				"iso-8859-$1",
			),
			(Regex::new(r"^l[-_]?(\d+)").expect("valid"), "iso-8859-$1"),
		]
	});
	let mut fixed = lower.to_string();
	for (pattern, replacement) in FIXES.iter() {
		fixed = pattern.replace(&fixed, *replacement).into_owned();
	}
	if let Some(encoding) = Encoding::for_label_no_replacement(fixed.as_bytes()) {
		return encoding.name().to_string();
	}
	fixed.to_uppercase()
}

/// `libcharset.decode(buf, charset)` (header words).
pub fn decode_charset(bytes: &[u8], charset: &str) -> String {
	let name = normalize_charset(charset);
	let lower = name.to_ascii_lowercase();
	if lower.starts_with("ascii")
		|| lower.starts_with("us-ascii")
		|| lower.contains("utf-8")
		|| lower.ends_with("7bit")
	{
		return String::from_utf8_lossy(bytes).into_owned();
	}
	match Encoding::for_label_no_replacement(name.as_bytes()) {
		Some(encoding) => encoding.decode_with_bom_removal(bytes).0.into_owned(),
		None => String::from_utf8_lossy(bytes).into_owned(),
	}
}

// --------------------------------------------------------- encoded words --

fn hex_value(b: u8) -> Option<u8> {
	match b {
		b'0'..=b'9' => Some(b - b'0'),
		b'a'..=b'f' => Some(b - b'a' + 10),
		b'A'..=b'F' => Some(b - b'A' + 10),
		_ => None,
	}
}

/// `libmime.decodeWord(charset, encoding, text)`.
pub fn decode_word(charset: &str, encoding: &str, text: &str) -> String {
	let charset = charset.split('*').next().unwrap_or_default();
	let bytes: Vec<u8> = match encoding.to_ascii_uppercase().as_str() {
		"Q" => {
			// `=\s+([0-9a-fA-F])` → `=$1`, then `[_\s]` → space.
			let chars: Vec<char> = text.chars().collect();
			let mut cleaned = String::with_capacity(text.len());
			let mut i = 0;
			while i < chars.len() {
				let c = chars[i];
				if c == '=' {
					let mut j = i + 1;
					while j < chars.len() && is_ws(chars[j]) {
						j += 1;
					}
					if j > i + 1 && j < chars.len() && chars[j].is_ascii_hexdigit() {
						cleaned.push('=');
						i = j;
						continue;
					}
				}
				cleaned.push(if c == '_' || is_ws(c) { ' ' } else { c });
				i += 1;
			}
			let buf = cleaned.into_bytes();
			let mut out = Vec::with_capacity(buf.len());
			let mut i = 0;
			let len = buf.len();
			while i < len {
				let c = buf[i];
				if i + 2 <= len
					&& c == b'='
					&& let (Some(h), Some(l)) = (
						hex_value(buf[i + 1]),
						buf.get(i + 2).copied().and_then(hex_value),
					) {
					out.push(h * 16 + l);
					i += 3;
					continue;
				}
				out.push(c);
				i += 1;
			}
			out
		}
		"B" => text
			.split('=')
			.filter(|s| !s.is_empty())
			.flat_map(|chunk| base64_decode(chunk.as_bytes()))
			.collect(),
		_ => text.as_bytes().to_vec(),
	};
	decode_charset(&bytes, charset)
}

/// One `=?charset?X?text?=` occurrence.
struct Word {
	start: usize,
	end: usize,
	charset: String,
	encoding: char,
	text: String,
}

static WORD: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"=\?([^?]+)\?([QqBb])\?([^?]*)\?=").expect("valid encoded-word pattern")
});

/// `libmime.decodeWords`: joins adjacent words of the same encoding and
/// charset (so split base64 decodes whole), drops whitespace between words,
/// then decodes words whose charset is `[\w_\-*]+`.
pub fn decode_words(input: &str) -> String {
	if !input.contains("=?") {
		return input.to_string();
	}
	let words: Vec<Word> = WORD
		.captures_iter(input)
		.filter_map(|c| {
			let whole = c.get(0)?;
			Some(Word {
				start: whole.start(),
				end: whole.end(),
				charset: c.get(1)?.as_str().to_string(),
				encoding: c.get(2)?.as_str().chars().next()?,
				text: c.get(3)?.as_str().to_string(),
			})
		})
		.collect();
	if words.is_empty() {
		return input.to_string();
	}

	let mut out = String::with_capacity(input.len());
	let mut cursor = 0;
	let mut i = 0;
	while i < words.len() {
		out.push_str(&input[cursor..words[i].start]);
		let charset = words[i].charset.clone();
		let encoding = words[i].encoding;
		let mut text = words[i].text.clone();
		let mut last = i;
		// Merge the following words of the same kind, if only whitespace
		// separates them.
		while last + 1 < words.len() {
			let next = &words[last + 1];
			let gap = &input[words[last].end..next.start];
			if !gap.chars().all(is_ws) {
				break;
			}
			if next.encoding.eq_ignore_ascii_case(&words[last].encoding)
				&& normalize_charset(&next.charset) == normalize_charset(&words[last].charset)
			{
				text.push_str(&next.text);
				last += 1;
			} else {
				break;
			}
		}
		let decodable = charset
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '*'));
		if decodable {
			out.push_str(&decode_word(&charset, &encoding.to_string(), &text));
		} else {
			out.push_str(&format!("=?{charset}?{encoding}?{text}?="));
		}
		cursor = words[last].end;
		i = last + 1;
		// Whitespace between this word and a following (unmerged) word goes.
		if i < words.len() && input[cursor..words[i].start].chars().all(is_ws) {
			cursor = words[i].start;
		}
	}
	out.push_str(&input[cursor..]);
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn folds_and_drops_mbox_lines() {
		let lines = parse_lines(b"From x\r\n cont\r\nSubject: a\r\n\tb\r\nX: 1\r\n\r\n");
		assert_eq!(lines.len(), 2);
		assert_eq!(lines[0].key, "subject");
		assert_eq!(lines[0].line, "Subject: a\r\n\tb");
		assert_eq!(header_value(&lines[0].line), "a b");
	}

	#[test]
	fn structured_values_and_rfc2231() {
		let parsed = parse_header_value(
			r#"text/plain; charset="utf-8"; name*0*=utf-8''r%C3%A9; name*1=sum.txt; flag"#,
		);
		assert_eq!(parsed.value.as_deref(), Some("text/plain"));
		assert_eq!(parsed.param("charset"), Some("utf-8"));
		assert_eq!(parsed.param("name"), Some("résum.txt"));
		assert_eq!(parsed.param("flag"), Some(""));
	}

	#[test]
	fn decodes_and_joins_encoded_words() {
		assert_eq!(decode_words("=?utf-8?q?Caf=C3=A9_time?="), "Café time");
		assert_eq!(
			decode_words("=?UTF-8?B?w4k=?= =?UTF-8?B?bG9kaWU=?= x"),
			"Élodie x"
		);
		assert_eq!(decode_words("=?utf-8?B?w4?= =?utf-8?B?k=?="), "É");
		assert_eq!(
			decode_words("a =?bad charset?Q?x?= b"),
			"a =?bad charset?Q?x?= b"
		);
	}
}
