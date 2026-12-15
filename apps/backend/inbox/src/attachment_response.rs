//! `attachmentResponse` from `lib/inbound-attachment-content.ts`: an
//! attachment download whose headers cannot be used for XSS (inline only for
//! safe image types, `application/octet-stream` otherwise, ASCII and RFC 5987
//! filenames, `nosniff`, `default-src 'none'; sandbox`, `private,
//! max-age=3600`).

use axum::{
	body::Body,
	http::{HeaderValue, StatusCode, header},
	response::Response,
};
use reloop_service::scope::js_trim;

use crate::{attachments::encode_uri_component, mailstore::content::AttachmentContent};

/// Only images are safe to render inline from our origin; everything else
/// (HTML, SVG, PDF with scripts...) is forced to download.
const INLINE_SAFE_TYPES: [&str; 7] = [
	"image/png",
	"image/jpeg",
	"image/jpg",
	"image/gif",
	"image/webp",
	"image/avif",
	"image/bmp",
];

/// The `content-type` and `content-disposition` values `attachmentResponse`
/// sends, split out for tests.
pub fn download_headers(filename: &str, content_type: &str, want_inline: bool) -> (String, String) {
	let lowered = content_type.to_lowercase();
	let content_type = js_trim(lowered.split(';').next().unwrap_or_default());
	let inline = want_inline && INLINE_SAFE_TYPES.contains(&content_type);
	let safe_name: String = filename
		.chars()
		.map(|c| match c {
			'\r' | '\n' | '"' | '\\' => '_',
			c => c,
		})
		.collect();
	// `/[^\x20-\x7e]/g` without the `u` flag works on UTF-16 code units, so a
	// character outside the BMP becomes two underscores.
	let mut ascii_name = String::with_capacity(safe_name.len());
	for c in safe_name.chars() {
		if (' '..='~').contains(&c) {
			ascii_name.push(c);
		} else {
			for _ in 0..c.len_utf16() {
				ascii_name.push('_');
			}
		}
	}
	let disposition = format!(
		"{}; filename=\"{ascii_name}\"; filename*=UTF-8''{}",
		if inline { "inline" } else { "attachment" },
		encode_uri_component(&safe_name)
	);
	let content_type = if inline {
		content_type.to_string()
	} else {
		"application/octet-stream".to_string()
	};
	(content_type, disposition)
}

/// `attachmentResponse`: build a download response with headers that can't
/// be used for XSS.
pub fn attachment_response(file: AttachmentContent, want_inline: bool) -> Response {
	let (content_type, disposition) =
		download_headers(&file.filename, &file.content_type, want_inline);
	let length = file.content.len();
	let mut response = Response::new(Body::from(file.content));
	*response.status_mut() = StatusCode::OK;
	let headers = response.headers_mut();
	// Both values are printable ASCII by construction.
	if let Ok(value) = HeaderValue::from_str(&content_type) {
		headers.insert(header::CONTENT_TYPE, value);
	}
	headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
	if let Ok(value) = HeaderValue::from_str(&disposition) {
		headers.insert(header::CONTENT_DISPOSITION, value);
	}
	headers.insert(
		header::X_CONTENT_TYPE_OPTIONS,
		HeaderValue::from_static("nosniff"),
	);
	headers.insert(
		header::CONTENT_SECURITY_POLICY,
		HeaderValue::from_static("default-src 'none'; sandbox"),
	);
	headers.insert(
		header::CACHE_CONTROL,
		HeaderValue::from_static("private, max-age=3600"),
	);
	response
}

#[cfg(test)]
mod tests {
	//! The `attachmentResponse` cases of `lib/inbound-attachment-content.test.ts`.
	use super::*;

	fn file(filename: &str, content_type: &str, content: &[u8]) -> AttachmentContent {
		AttachmentContent {
			filename: filename.into(),
			content_type: content_type.into(),
			content: content.to_vec(),
		}
	}

	fn header<'a>(res: &'a Response, name: &str) -> &'a str {
		res.headers().get(name).unwrap().to_str().unwrap()
	}

	#[test]
	fn forces_non_images_to_download() {
		let res = attachment_response(file("x.html", "text/html", b"<script>"), true);
		assert_eq!(header(&res, "content-type"), "application/octet-stream");
		assert!(header(&res, "content-disposition").starts_with("attachment;"));
	}

	#[test]
	fn renders_images_inline_on_request_and_escapes_the_filename() {
		let png = [0x89, 0x50, 0x4e, 0x47, 1, 2, 3];
		let res = attachment_response(file("ré\"sumé.png", "image/png", &png), true);
		assert_eq!(res.status(), 200);
		assert_eq!(header(&res, "content-type"), "image/png");
		assert_eq!(
			header(&res, "content-disposition"),
			"inline; filename=\"r__sum_.png\"; filename*=UTF-8''r%C3%A9_sum%C3%A9.png"
		);
		assert_eq!(header(&res, "content-length"), "7");
		assert_eq!(header(&res, "x-content-type-options"), "nosniff");
		assert_eq!(
			header(&res, "content-security-policy"),
			"default-src 'none'; sandbox"
		);
		assert_eq!(header(&res, "cache-control"), "private, max-age=3600");
	}

	#[test]
	fn images_download_unless_inline_is_asked_and_params_are_ignored() {
		let (ct, cd) = download_headers("a.png", "image/png", false);
		assert_eq!(ct, "application/octet-stream");
		assert!(cd.starts_with("attachment;"));
		let (ct, _) = download_headers("a.png", " IMAGE/PNG ; name=a.png", true);
		assert_eq!(ct, "image/png");
	}

	#[test]
	fn astral_characters_become_two_underscores() {
		let (_, cd) = download_headers("a😀\r\n.txt", "text/plain", false);
		assert_eq!(
			cd,
			"attachment; filename=\"a____.txt\"; filename*=UTF-8''a%F0%9F%98%80__.txt"
		);
	}
}
