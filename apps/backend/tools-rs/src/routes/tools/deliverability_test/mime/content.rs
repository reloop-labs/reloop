//! Body decoders as the TS pipeline ran them: libbase64 (Bun's lenient
//! base64), libqp, format=flowed (libmime), then iconv-lite for the charset.

use encoding_rs::Encoding;

use super::super::js::latin1;

fn b64_value(b: u8) -> Option<u32> {
	match b {
		b'A'..=b'Z' => Some(u32::from(b - b'A')),
		b'a'..=b'z' => Some(u32::from(b - b'a') + 26),
		b'0'..=b'9' => Some(u32::from(b - b'0') + 52),
		b'+' | b'-' => Some(62),
		b'/' | b'_' => Some(63),
		_ => None,
	}
}

/// `Buffer.from(s, "base64")` as Bun decodes it: skips characters outside
/// the alphabet, stops at the first `=`, and a trailing group of 2 or 3
/// characters still yields 1 or 2 bytes.
pub fn base64_decode(input: &[u8]) -> Vec<u8> {
	let mut out = Vec::with_capacity(input.len() / 4 * 3 + 3);
	let mut acc: u32 = 0;
	let mut count = 0;
	for &b in input {
		if b == b'=' {
			break;
		}
		let Some(v) = b64_value(b) else {
			continue;
		};
		acc = (acc << 6) | v;
		count += 1;
		if count == 4 {
			out.push((acc >> 16) as u8);
			out.push((acc >> 8) as u8);
			out.push(acc as u8);
			acc = 0;
			count = 0;
		}
	}
	match count {
		2 => out.push((acc >> 4) as u8),
		3 => {
			out.push((acc >> 10) as u8);
			out.push((acc >> 2) as u8);
		}
		_ => {}
	}
	out
}

/// libbase64's streaming `Decoder` over the writes the splitter made: each
/// write is cleaned to the base64 alphabet (bytes read as 7-bit ASCII), whole
/// 4-character groups decode per write and the remainder carries over.
pub fn base64_stream(writes: &[&[u8]]) -> Vec<u8> {
	let mut out = Vec::new();
	let mut carry: Vec<u8> = Vec::new();
	for write in writes {
		if write.is_empty() {
			continue;
		}
		let mut b64 = std::mem::take(&mut carry);
		b64.extend(
			write
				.iter()
				.map(|b| b & 0x7f)
				.filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')),
		);
		if b64.len() < 4 {
			carry = b64;
			continue;
		}
		let rem = b64.len() % 4;
		if rem > 0 {
			carry = b64.split_off(b64.len() - rem);
		}
		out.extend(base64_decode(&b64));
	}
	if !carry.is_empty() {
		out.extend(base64_decode(&carry));
	}
	out
}

/// libqp `decode` over the whole body. The input is read as UTF-8 first and
/// each UTF-16 unit is stored as its low byte, as the TS Buffer did.
pub fn qp_decode(input: &[u8]) -> Vec<u8> {
	let text = String::from_utf8_lossy(input);
	// `.replace(/[\t ]+$/gm, '')`: trailing blanks before a line break or
	// at the end.
	let mut stripped = String::with_capacity(text.len());
	for (index, line) in text.split('\n').enumerate() {
		if index > 0 {
			stripped.push('\n');
		}
		// `$` in multiline mode also matches before `\r`? No: only before
		// `\n` (and `\r`, ` `, ` ` are line terminators in JS).
		stripped.push_str(&strip_trailing_blanks_js(line));
	}
	// `.replace(/\=(?:\r?\n|$)/g, '')`: soft line breaks.
	let units: Vec<u16> = stripped.encode_utf16().collect();
	let mut cleaned: Vec<u16> = Vec::with_capacity(units.len());
	let mut i = 0;
	while i < units.len() {
		if units[i] == u16::from(b'=') {
			if units.get(i + 1) == Some(&u16::from(b'\n')) {
				i += 2;
				continue;
			}
			if units.get(i + 1) == Some(&u16::from(b'\r'))
				&& units.get(i + 2) == Some(&u16::from(b'\n'))
			{
				i += 3;
				continue;
			}
			if i + 1 == units.len() {
				i += 1;
				continue;
			}
		}
		cleaned.push(units[i]);
		i += 1;
	}
	let is_hex = |u: u16| u < 128 && (u as u8).is_ascii_hexdigit();
	let encoded = cleaned
		.windows(3)
		.filter(|w| w[0] == u16::from(b'=') && is_hex(w[1]) && is_hex(w[2]))
		.count();
	let mut out = Vec::with_capacity(cleaned.len());
	let mut i = 0;
	while i < cleaned.len() {
		let u = cleaned[i];
		if u == u16::from(b'=')
			&& i + 2 < cleaned.len()
			&& is_hex(cleaned[i + 1])
			&& is_hex(cleaned[i + 2])
		{
			let hex = [cleaned[i + 1] as u8, cleaned[i + 2] as u8];
			let value = std::str::from_utf8(&hex)
				.ok()
				.and_then(|h| u8::from_str_radix(h, 16).ok())
				.unwrap_or(0);
			out.push(value);
			i += 3;
			continue;
		}
		out.push((u & 0xff) as u8);
		i += 1;
	}
	// The TS buffer was sized `length - 2 * matches`; writes past it vanished.
	let size = cleaned.len().saturating_sub(2 * encoded);
	out.truncate(size);
	out
}

/// JS `[\t ]+$` with the `m` flag for one `\n`-free line: `$` also matches
/// before `\r`, U+2028 and U+2029, so blanks before those go too.
pub fn strip_trailing_blanks_js(line: &str) -> String {
	let mut out = String::with_capacity(line.len());
	let mut pending = String::new();
	for c in line.chars() {
		match c {
			'\t' | ' ' => pending.push(c),
			'\r' | '\u{2028}' | '\u{2029}' => {
				pending.clear();
				out.push(c);
			}
			_ => {
				out.push_str(&pending);
				pending.clear();
				out.push(c);
			}
		}
	}
	out
}

/// `libmime.decodeFlowed` over the bytes (as a Latin-1 string).
pub fn decode_flowed(bytes: &[u8], del_sp: bool) -> Vec<u8> {
	let text = latin1(bytes);
	let mut result: Vec<String> = Vec::new();
	let mut buffer: Option<String> = None;
	for raw in text.split('\n') {
		let line = raw.strip_suffix('\r').unwrap_or(raw);
		let soft = buffer
			.as_ref()
			.is_some_and(|b| b.ends_with(' ') && !(b == "-- " || b.ends_with("\n-- ")));
		if soft {
			if let Some(b) = buffer.as_mut() {
				if del_sp {
					b.pop();
				}
				b.push_str(line);
			}
		} else {
			if let Some(b) = buffer.take() {
				result.push(b);
			}
			buffer = Some(line.to_string());
		}
	}
	if let Some(b) = buffer.filter(|b| !b.is_empty()) {
		result.push(b);
	}
	let joined = result.join("\n");
	// `.replace(/^ /gm, '')`: one stuffed space at each line start.
	let mut out = String::with_capacity(joined.len());
	let mut at_line_start = true;
	for c in joined.chars() {
		if at_line_start && c == ' ' {
			at_line_start = false;
			continue;
		}
		at_line_start = matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
		out.push(c);
	}
	out.chars().map(|c| c as u32 as u8).collect()
}

/// iconv-lite's canonical form of a charset name.
fn iconv_canonical(charset: &str) -> String {
	let lower = charset.to_lowercase();
	let lower = match lower.rfind(':') {
		Some(at)
			if lower.len() - at == 5 && lower[at + 1..].bytes().all(|b| b.is_ascii_digit()) =>
		{
			lower[..at].to_string()
		}
		_ => lower,
	};
	lower
		.chars()
		.filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
		.collect()
}

/// The encoding iconv-lite would pick for `charset`, as far as encoding_rs
/// knows it (WHATWG labels plus iconv-lite's squashed spellings).
fn iconv_encoding(trimmed: &str, canonical: &str) -> Option<&'static Encoding> {
	if let Some(encoding) = Encoding::for_label_no_replacement(trimmed.as_bytes()) {
		return Some(encoding);
	}
	match canonical {
		"utf16le" | "ucs2" => return Some(encoding_rs::UTF_16LE),
		"utf16be" => return Some(encoding_rs::UTF_16BE),
		_ => {}
	}
	for prefix in ["windows", "win", "cp"] {
		if let Some(number) = canonical.strip_prefix(prefix)
			&& !number.is_empty()
			&& number.bytes().all(|b| b.is_ascii_digit())
		{
			return Encoding::for_label_no_replacement(format!("windows-{number}").as_bytes());
		}
	}
	Encoding::for_label_no_replacement(canonical.as_bytes())
}

/// The body text of an inline text part: `charset` decoding as mailparser
/// did it (UTF-8 for `ascii`/`us-ascii`/`utf-8` and unknown charsets,
/// iconv-lite otherwise), then `\r\n` → `\n`.
pub fn decode_text(bytes: &[u8], charset: Option<&str>) -> String {
	let charset = charset.unwrap_or("utf-8");
	let squashed: String = charset
		.to_lowercase()
		.chars()
		.filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
		.collect();
	let text = if matches!(squashed.as_str(), "ascii" | "usascii" | "utf8") {
		String::from_utf8_lossy(bytes).into_owned()
	} else {
		let trimmed = charset.trim().to_lowercase();
		let canonical = iconv_canonical(&trimmed);
		if matches!(
			canonical.as_str(),
			"latin1"
				| "iso88591"
				| "l1"
				| "cp819"
				| "ibm819"
				| "isoir100"
				| "csisolatin1"
				| "binary"
				| "iso885911987"
		) {
			latin1(bytes)
		} else if canonical == "utf16" {
			encoding_rs::UTF_16LE.decode(bytes).0.into_owned()
		} else if let Some(encoding) = iconv_encoding(&trimmed, &canonical) {
			encoding.decode_with_bom_removal(bytes).0.into_owned()
		} else {
			String::from_utf8_lossy(bytes).into_owned()
		}
	};
	if text.contains('\r') {
		text.replace("\r\n", "\n")
	} else {
		text
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn base64_matches_bun() {
		assert_eq!(base64_decode(b"QQ==QQ=="), b"A");
		assert_eq!(base64_decode(b"QUJD=REVG"), b"ABC");
		assert_eq!(base64_decode(b"QQ"), b"A");
		assert!(base64_decode(b"Q").is_empty());
		assert_eq!(base64_decode(b"QUJD RA=="), b"ABCD");
		assert_eq!(base64_decode(b"-_8"), [251, 255]);
		assert_eq!(base64_stream(&[b"QQ==QUJDRA"]), b"AD");
	}

	#[test]
	fn qp_soft_breaks_and_escapes() {
		assert_eq!(
			qp_decode(b"r=E9sum=E9.=\r\n Merci =3D x  \r\n"),
			b"r\xe9sum\xe9. Merci = x\r\n"
		);
	}

	#[test]
	fn flowed_lines_join() {
		let out = decode_flowed(
			b"This is a flowed \r\nline that contin\r\n ues.\r\n> quoted\r\n",
			true,
		);
		assert_eq!(out, b"This is a flowedline that contin\nues.\n> quoted");
	}

	#[test]
	fn charsets_follow_iconv_lite() {
		assert_eq!(decode_text(b"caf\xe9\r\n", Some("iso-8859-1")), "café\n");
		assert_eq!(decode_text(b"\x80", Some("windows-1252")), "€");
		assert_eq!(decode_text(b"\x80", Some("latin1")), "\u{80}");
		assert_eq!(decode_text("Café".as_bytes(), Some("x-unknown")), "Café");
	}
}
