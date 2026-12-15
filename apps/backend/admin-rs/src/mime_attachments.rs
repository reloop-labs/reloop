//! Attachments of a stored raw MIME message (`lib/mime-attachments.ts`;
//! tests ported from `test/mime-attachments.test.ts`).
//!
//! A minimal, dependency-free RFC 5322 / MIME multipart reader for what our
//! pipeline stores in `email_log.raw_message` (nodemailer, KumoMTA):
//! multipart/mixed|related|alternative with base64 bodies, plus
//! quoted-printable and 7bit fallbacks. Used by the emails group to report
//! real attachment sizes and to serve an attachment download.
//!
//! Differences from the TS version, all deliberate:
//! - Quoted-printable bodies decode to their exact bytes. TS round-tripped
//!   them through a UTF-8 string, which corrupted binary attachments.
//! - Multipart nesting is capped at [`MAX_DEPTH`] so a hostile message cannot
//!   recurse without bound.
//! - A header parameter must start at a parameter boundary, so `name=`
//!   no longer matches inside `filename=` or `xname=`.
//! - RFC 2047 encoded words are decoded with their declared charset (TS
//!   assumed UTF-8).

use std::sync::LazyLock;

use regex::Regex;

/// Deepest `multipart/*` nesting followed. Real mail nests two or three
/// levels (mixed → related → alternative).
pub const MAX_DEPTH: usize = 16;

/// One file attachment found in the MIME tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAttachment {
	pub filename: String,
	pub content_type: String,
	pub content_id: Option<String>,
	pub bytes: Vec<u8>,
}

/// What [`find_mime_attachment`] needs from a stored attachment row.
#[derive(Debug, Clone, Copy)]
pub struct StoredAttachmentMeta<'a> {
	pub filename: &'a str,
	pub content_id: Option<&'a str>,
}

static ENCODED_WORD: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"=\?([^?\s]+)\?([bBqQ])\?([^?]*)\?=").expect("valid regex"));
static BOUNDARY: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r#"(?i)boundary="?([^";\s]+)"?"#).expect("valid regex"));
static RFC2231: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^([^']*)'[^']*'(.*)$").expect("valid regex"));
static FOLD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\r?\n[ \t]+").expect("valid regex"));
static QUOTED_ESCAPE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"\\(.)").expect("valid regex"));

/// The first `\r?\n\r?\n` in `text`: (start of the separator, its length).
fn blank_line(text: &str) -> Option<(usize, usize)> {
	let bytes = text.as_bytes();
	let mut i = 0;
	while i < bytes.len() {
		if bytes[i] == b'\r' || bytes[i] == b'\n' {
			let mut j = i;
			if bytes[j] == b'\r' {
				j += 1;
			}
			if j < bytes.len() && bytes[j] == b'\n' {
				let mut k = j + 1;
				if k < bytes.len() && bytes[k] == b'\r' {
					k += 1;
				}
				if k < bytes.len() && bytes[k] == b'\n' {
					return Some((i, k + 1 - i));
				}
			}
		}
		i += 1;
	}
	None
}

/// Drops one leading `\r?\n`.
fn strip_leading_newline(text: &str) -> &str {
	text.strip_prefix("\r\n")
		.or_else(|| text.strip_prefix('\n'))
		.unwrap_or(text)
}

/// Drops one trailing `\r?\n`.
fn strip_trailing_newline(text: &str) -> &str {
	text.strip_suffix("\r\n")
		.or_else(|| text.strip_suffix('\n'))
		.unwrap_or(text)
}

/// Lenient base64 like Node's `Buffer.from(s, "base64")`: standard and
/// URL-safe alphabets, anything else (whitespace, junk) skipped, padding
/// optional and treated as the end of the data.
pub fn decode_base64_lenient(input: &str) -> Vec<u8> {
	let mut out = Vec::with_capacity(input.len() / 4 * 3);
	let mut buffer: u32 = 0;
	let mut bits = 0u8;
	for byte in input.bytes() {
		let value = match byte {
			b'A'..=b'Z' => byte - b'A',
			b'a'..=b'z' => byte - b'a' + 26,
			b'0'..=b'9' => byte - b'0' + 52,
			b'+' | b'-' => 62,
			b'/' | b'_' => 63,
			b'=' => break,
			_ => continue,
		};
		buffer = (buffer << 6) | u32::from(value);
		bits += 6;
		if bits >= 8 {
			bits -= 8;
			out.push((buffer >> bits) as u8);
			buffer &= (1 << bits) - 1;
		}
	}
	out
}

/// Quoted-printable to bytes: soft line breaks (`=\r?\n`) removed, `=XX`
/// decoded, everything else kept byte for byte.
pub fn decode_quoted_printable(input: &str) -> Vec<u8> {
	let bytes = input.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		let byte = bytes[i];
		if byte == b'=' {
			if bytes.get(i + 1) == Some(&b'\n') {
				i += 2;
				continue;
			}
			if bytes.get(i + 1) == Some(&b'\r') && bytes.get(i + 2) == Some(&b'\n') {
				i += 3;
				continue;
			}
			if let (Some(hi), Some(lo)) = (
				bytes.get(i + 1).and_then(|b| (*b as char).to_digit(16)),
				bytes.get(i + 2).and_then(|b| (*b as char).to_digit(16)),
			) {
				out.push((hi * 16 + lo) as u8);
				i += 3;
				continue;
			}
		}
		out.push(byte);
		i += 1;
	}
	out
}

/// Bytes in `charset` (a MIME label; unknown labels read as UTF-8) as text.
fn decode_charset(charset: &str, bytes: &[u8]) -> String {
	let encoding =
		encoding_rs::Encoding::for_label(charset.trim().as_bytes()).unwrap_or(encoding_rs::UTF_8);
	encoding.decode_without_bom_handling(bytes).0.into_owned()
}

/// RFC 2047 encoded words (`=?utf-8?B?...?=`, `=?utf-8?Q?...?=`) decoded.
pub fn decode_rfc2047(value: &str) -> String {
	ENCODED_WORD
		.replace_all(value, |caps: &regex::Captures<'_>| {
			let charset = &caps[1];
			let text = &caps[3];
			let bytes = if caps[2].eq_ignore_ascii_case("B") {
				decode_base64_lenient(text)
			} else {
				decode_quoted_printable(&text.replace('_', " "))
			};
			decode_charset(charset, &bytes)
		})
		.into_owned()
}

/// Header name (lowercased) → first value, with folded lines unfolded.
fn parse_header_block(block: &str) -> Vec<(String, String)> {
	let unfolded = FOLD.replace_all(block, " ");
	let mut headers: Vec<(String, String)> = Vec::new();
	for line in unfolded.split('\n') {
		let line = line.strip_suffix('\r').unwrap_or(line);
		let Some(index) = line.find(':') else {
			continue;
		};
		if index == 0 {
			continue;
		}
		let name = line[..index].trim().to_ascii_lowercase();
		let value = line[index + 1..].trim().to_string();
		if !headers.iter().any(|(existing, _)| *existing == name) {
			headers.push((name, value));
		}
	}
	headers
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
	headers
		.iter()
		.find(|(key, _)| key == name)
		.map(|(_, value)| value.as_str())
}

/// A parameter (`filename`, `name`) of a structured header value, unquoted
/// and decoded (RFC 2231 `charset'lang'%XX` or RFC 2047 encoded words).
pub fn header_param(value: &str, param: &str) -> Option<String> {
	let pattern = format!(
		r#"(?i)(?:^|[;\s]){}\*?=\s*("(?:[^"\\]|\\.)*"|[^;\s]+)"#,
		regex::escape(param)
	);
	let re = Regex::new(&pattern).ok()?;
	let captured = re.captures(value)?.get(1)?.as_str().trim();
	let mut raw = captured.to_string();
	if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
		raw = QUOTED_ESCAPE
			.replace_all(&raw[1..raw.len() - 1], "$1")
			.into_owned();
	}
	if raw.contains('%')
		&& let Some(caps) = RFC2231.captures(&raw)
		&& let Some(encoded) = caps.get(2).filter(|m| !m.as_str().is_empty())
	{
		let charset = caps.get(1).map_or("", |m| m.as_str());
		let bytes: Vec<u8> = percent_encoding::percent_decode_str(encoded.as_str()).collect();
		// `decodeURIComponent` throws on bad UTF-8, so TS kept the raw value;
		// a declared non-UTF-8 charset is honored instead.
		if charset.is_empty() || charset.eq_ignore_ascii_case("utf-8") {
			return Some(String::from_utf8(bytes).unwrap_or(raw));
		}
		return Some(decode_charset(charset, &bytes));
	}
	Some(decode_rfc2047(&raw))
}

/// The `boundary` parameter of a `Content-Type`.
pub fn boundary_from(content_type: Option<&str>) -> Option<String> {
	let caps = BOUNDARY.captures(content_type?)?;
	Some(caps.get(1)?.as_str().trim_end_matches('"').to_string())
}

fn decode_body(body: &str, encoding: &str) -> Vec<u8> {
	let encoding = encoding.trim().to_ascii_lowercase();
	match encoding.as_str() {
		"base64" => decode_base64_lenient(body),
		"quoted-printable" => decode_quoted_printable(body),
		_ => strip_leading_newline(body).as_bytes().to_vec(),
	}
}

/// The parts between `--boundary` delimiters (preamble and epilogue dropped).
fn split_parts<'a>(body: &'a str, boundary: &str) -> Vec<&'a str> {
	let delimiter = format!("--{boundary}");
	let chunks: Vec<&str> = body.split(delimiter.as_str()).collect();
	if chunks.len() < 3 {
		return Vec::new();
	}
	chunks[1..chunks.len() - 1]
		.iter()
		.map(|chunk| strip_trailing_newline(strip_leading_newline(chunk)))
		.collect()
}

fn collect_attachments(raw: &str, boundary: &str, depth: usize, out: &mut Vec<ParsedAttachment>) {
	if depth > MAX_DEPTH {
		return;
	}
	for part in split_parts(raw, boundary) {
		let Some((sep, sep_len)) = blank_line(part) else {
			continue;
		};
		let headers = parse_header_block(&part[..sep]);
		let body = &part[sep + sep_len..];
		let content_type = header(&headers, "content-type").unwrap_or_default();
		if content_type
			.get(..10)
			.is_some_and(|p| p.eq_ignore_ascii_case("multipart/"))
			&& let Some(nested) = boundary_from(Some(content_type))
		{
			collect_attachments(body, &nested, depth + 1, out);
			continue;
		}
		let disposition = header(&headers, "content-disposition").unwrap_or_default();
		let Some(filename) =
			header_param(disposition, "filename").or_else(|| header_param(content_type, "name"))
		else {
			// text/html bodies, not attachments
			continue;
		};
		let mime = content_type.split(';').next().unwrap_or_default().trim();
		let mime = if mime.is_empty() {
			"application/octet-stream"
		} else {
			mime
		};
		let content_id = header(&headers, "content-id").map(|cid| {
			let cid = cid.trim();
			if cid.len() >= 2 && cid.starts_with('<') && cid.ends_with('>') {
				cid[1..cid.len() - 1].to_string()
			} else {
				cid.to_string()
			}
		});
		out.push(ParsedAttachment {
			filename,
			content_type: mime.to_ascii_lowercase(),
			content_id,
			bytes: decode_body(
				body,
				header(&headers, "content-transfer-encoding").unwrap_or("7bit"),
			),
		});
	}
}

/// All file attachments embedded in a raw RFC 822 message, in MIME order.
pub fn parse_mime_attachments(raw_message: &str) -> Vec<ParsedAttachment> {
	let Some((sep, sep_len)) = blank_line(raw_message) else {
		return Vec::new();
	};
	let headers = parse_header_block(&raw_message[..sep]);
	let body = &raw_message[sep + sep_len..];
	let Some(boundary) = boundary_from(header(&headers, "content-type")) else {
		return Vec::new();
	};
	let mut out = Vec::new();
	collect_attachments(body, &boundary, 0, &mut out);
	out
}

/// Index of the parsed attachment for a stored row: exact filename, then
/// content-ID, then `fallback_index` in MIME order.
pub fn match_attachment(
	parsed: &[ParsedAttachment],
	meta: StoredAttachmentMeta<'_>,
	fallback_index: usize,
) -> Option<usize> {
	if let Some(i) = parsed.iter().position(|p| p.filename == meta.filename) {
		return Some(i);
	}
	if let Some(cid) = meta.content_id.filter(|cid| !cid.is_empty())
		&& let Some(i) = parsed
			.iter()
			.position(|p| p.content_id.as_deref() == Some(cid))
	{
		return Some(i);
	}
	(fallback_index < parsed.len()).then_some(fallback_index)
}

/// Match a stored attachment row to its bytes in the MIME payload.
/// Prefers exact filename, then content-ID, then MIME order, then the first.
pub fn find_mime_attachment(
	raw_message: &str,
	meta: StoredAttachmentMeta<'_>,
	fallback_index: usize,
) -> Option<ParsedAttachment> {
	let mut parsed = parse_mime_attachments(raw_message);
	if parsed.is_empty() {
		return None;
	}
	let index = match_attachment(&parsed, meta, fallback_index).unwrap_or(0);
	Some(parsed.swap_remove(index))
}

/// Strip CR/LF and quotes so a filename is safe for `Content-Disposition`.
pub fn sanitize_filename(filename: &str) -> String {
	let cleaned: String = filename
		.chars()
		.filter(|c| !matches!(c, '\r' | '\n' | '"'))
		.collect();
	let trimmed = cleaned.trim();
	if trimmed.is_empty() {
		"attachment".to_string()
	} else {
		trimmed.to_string()
	}
}

/// Types a browser may show inline without running script. Anything else
/// (HTML, SVG, XML, JavaScript, unknown) is served as an opaque download.
const SAFE_DOWNLOAD_TYPES: [&str; 7] = [
	"application/pdf",
	"image/gif",
	"image/jpeg",
	"image/png",
	"image/webp",
	"text/csv",
	"text/plain",
];

/// `Content-Type` for an attachment download. The stored type comes from the
/// sender's MIME, so it is untrusted: kept only when allow-listed, without
/// parameters.
pub fn safe_download_content_type(content_type: Option<&str>) -> &'static str {
	let base = content_type
		.unwrap_or_default()
		.split(';')
		.next()
		.unwrap_or_default()
		.trim()
		.to_ascii_lowercase();
	SAFE_DOWNLOAD_TYPES
		.iter()
		.find(|safe| **safe == base)
		.copied()
		.unwrap_or("application/octet-stream")
}

#[cfg(test)]
mod tests {
	use super::*;

	const PDF_CONTENT: &str = "%PDF-1.4 fake pdf bytes for test";
	// base64 of PDF_CONTENT
	const PDF_B64: &str = "JVBERi0xLjQgZmFrZSBwZGYgYnl0ZXMgZm9yIHRlc3Q=";

	fn raw() -> String {
		[
			"From: \"Iron Will Capital\" <mail@mail.ironwillcapital.net>",
			"To: illarecords@yahoo.com",
			"Subject: Cashout summary",
			"MIME-Version: 1.0",
			"Content-Type: multipart/mixed; boundary=\"----boundary123\"",
			"",
			"------boundary123",
			"Content-Type: text/plain; charset=\"utf-8\"",
			"Content-Transfer-Encoding: 7bit",
			"",
			"See attached.",
			"------boundary123",
			"Content-Type: application/pdf; name=\"Equipment_Cashout_Summary.pdf\"",
			"Content-Transfer-Encoding: base64",
			"Content-Disposition: attachment; filename=\"Equipment_Cashout_Summary.pdf\"",
			"",
			PDF_B64,
			"------boundary123--",
			"",
		]
		.join("\r\n")
	}

	#[test]
	fn base64_fixture_is_right() {
		assert_eq!(decode_base64_lenient(PDF_B64), PDF_CONTENT.as_bytes());
		assert_eq!(decode_base64_lenient("aGk\r\n"), b"hi");
		assert_eq!(decode_base64_lenient("aGVsbG8"), b"hello");
	}

	#[test]
	fn extracts_a_base64_pdf_with_filename_and_bytes() {
		let parsed = parse_mime_attachments(&raw());
		assert_eq!(parsed.len(), 1);
		assert_eq!(parsed[0].filename, "Equipment_Cashout_Summary.pdf");
		assert_eq!(parsed[0].content_type, "application/pdf");
		assert_eq!(parsed[0].bytes, PDF_CONTENT.as_bytes());
	}

	#[test]
	fn returns_empty_for_non_multipart_messages() {
		assert!(parse_mime_attachments("Subject: hi\r\n\r\njust text").is_empty());
	}

	#[test]
	fn matches_stored_meta_by_filename() {
		let meta = StoredAttachmentMeta {
			filename: "Equipment_Cashout_Summary.pdf",
			content_id: None,
		};
		let found = find_mime_attachment(&raw(), meta, 0).unwrap();
		assert_eq!(found.bytes, PDF_CONTENT.as_bytes());
	}

	#[test]
	fn returns_none_when_nothing_matches() {
		let meta = StoredAttachmentMeta {
			filename: "missing.pdf",
			content_id: None,
		};
		assert!(find_mime_attachment("Subject: hi\r\n\r\njust text", meta, 0).is_none());
	}

	#[test]
	fn strips_crlf_to_prevent_header_injection() {
		assert_eq!(
			sanitize_filename("a.pdf\r\nX-Injected: 1"),
			"a.pdfX-Injected: 1"
		);
		assert_eq!(sanitize_filename(" \"\r\n "), "attachment");
	}

	#[test]
	fn keeps_allow_listed_types_without_parameters() {
		assert_eq!(
			safe_download_content_type(Some("application/PDF; name=x.pdf")),
			"application/pdf"
		);
		assert_eq!(safe_download_content_type(Some("image/png")), "image/png");
	}

	#[test]
	fn downgrades_anything_a_browser_could_render_as_active_content() {
		for kind in [
			Some("text/html"),
			Some("image/svg+xml"),
			Some("application/xhtml+xml"),
			Some("text/javascript"),
			Some(""),
			None,
		] {
			assert_eq!(safe_download_content_type(kind), "application/octet-stream");
		}
	}

	#[test]
	fn nested_multipart_quoted_printable_and_content_ids() {
		let raw = [
			"Content-Type: multipart/mixed; boundary=outer",
			"",
			"--outer",
			"Content-Type: multipart/related;",
			"\tboundary=\"inner\"",
			"",
			"--inner",
			"Content-Type: text/html",
			"",
			"<p>hi</p>",
			"--inner",
			"Content-Type: image/PNG; name=logo.png",
			"Content-ID: <logo@x>",
			"Content-Transfer-Encoding: quoted-printable",
			"",
			"=89PNG=\r\n=00=FF",
			"--inner--",
			"--outer",
			"Content-Type: text/plain",
			"Content-Disposition: attachment; filename*=UTF-8''r%C3%A9sum%C3%A9.txt",
			"",
			"plain",
			"--outer--",
		]
		.join("\r\n");
		let parsed = parse_mime_attachments(&raw);
		assert_eq!(parsed.len(), 2);
		assert_eq!(parsed[0].filename, "logo.png");
		assert_eq!(parsed[0].content_type, "image/png");
		assert_eq!(parsed[0].content_id.as_deref(), Some("logo@x"));
		// Binary bytes survive quoted-printable intact.
		assert_eq!(parsed[0].bytes, vec![0x89, b'P', b'N', b'G', 0x00, 0xFF]);
		assert_eq!(parsed[1].filename, "résumé.txt");
		assert_eq!(parsed[1].bytes, b"plain");

		let by_cid = StoredAttachmentMeta {
			filename: "renamed.png",
			content_id: Some("logo@x"),
		};
		assert_eq!(match_attachment(&parsed, by_cid, 1), Some(0));
		let by_index = StoredAttachmentMeta {
			filename: "other",
			content_id: None,
		};
		assert_eq!(match_attachment(&parsed, by_index, 1), Some(1));
		assert_eq!(match_attachment(&parsed, by_index, 9), None);
	}

	#[test]
	fn header_params() {
		assert_eq!(
			header_param("attachment; filename=\"a \\\"b\\\".pdf\"", "filename").as_deref(),
			Some("a \"b\".pdf")
		);
		assert_eq!(
			header_param("text/plain; name==?utf-8?B?aMOpLnR4dA==?=", "name").as_deref(),
			Some("hé.txt")
		);
		assert_eq!(
			header_param(
				"text/plain; name==?iso-8859-1?Q?caf=E9_au_lait.txt?=",
				"name"
			)
			.as_deref(),
			Some("café au lait.txt")
		);
		// `name` does not match inside `filename`.
		assert_eq!(header_param("attachment; filename=x.pdf", "name"), None);
		assert_eq!(header_param("", "filename"), None);
		assert_eq!(
			boundary_from(Some("multipart/mixed; BOUNDARY=\"abc\"")).as_deref(),
			Some("abc")
		);
	}

	#[test]
	fn nesting_is_bounded() {
		let mut raw = String::from("Content-Type: multipart/mixed; boundary=b0\r\n\r\n");
		for depth in 0..(MAX_DEPTH + 5) {
			raw.push_str(&format!(
				"--b{depth}\r\nContent-Type: multipart/mixed; boundary=b{}\r\n\r\n",
				depth + 1
			));
		}
		// Must return (not overflow the stack) and find nothing.
		assert!(parse_mime_attachments(&raw).is_empty());
	}
}
