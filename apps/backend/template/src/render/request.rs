//! Request validation and the document Chromium renders: a port of
//! `html-document.ts`, plus the pixel budget from `html-to-image.ts`.

use super::{config::*, errors};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
	Png,
	Jpeg,
	Webp,
}

impl ImageFormat {
	pub fn parse(value: &str) -> Option<Self> {
		match value.to_lowercase().as_str() {
			"png" => Some(Self::Png),
			"jpeg" => Some(Self::Jpeg),
			"webp" => Some(Self::Webp),
			_ => None,
		}
	}

	pub fn as_str(self) -> &'static str {
		match self {
			Self::Png => "png",
			Self::Jpeg => "jpeg",
			Self::Webp => "webp",
		}
	}

	/// `contentTypeFor`.
	pub fn content_type(self) -> &'static str {
		match self {
			Self::Png => "image/png",
			Self::Jpeg => "image/jpeg",
			Self::Webp => "image/webp",
		}
	}
}

/// A validated render: `HtmlToImageRequest`.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderRequest {
	/// Trimmed, at most `MAX_HTML_BYTES`.
	pub html: String,
	/// CSS px, an integer in `MIN_WIDTH..=MAX_WIDTH`.
	pub width: u32,
	pub format: ImageFormat,
	/// 1–100; used for jpeg and webp.
	pub quality: u8,
	/// Device scale factor, `MIN_SCALE..=MAX_SCALE`.
	pub scale: f64,
}

/// Raw input, as `parseHtmlToImageRequest` receives it.
#[derive(Debug, Default, Clone)]
pub struct RenderInput<'a> {
	pub html: Option<&'a str>,
	pub width: Option<f64>,
	pub format: Option<&'a str>,
	pub quality: Option<f64>,
	pub scale: Option<f64>,
}

/// `parseHtmlToImageRequest`.
pub fn parse_render_request(
	input: RenderInput<'_>,
) -> Result<RenderRequest, reloop_service::ApiError> {
	let html = js_trim(input.html.unwrap_or(""));
	if html.is_empty() {
		return Err(errors::html_required());
	}
	if html.len() > MAX_HTML_BYTES {
		return Err(errors::html_too_large(html.len(), MAX_HTML_BYTES));
	}

	let width = input.width.unwrap_or(DEFAULT_WIDTH);
	if !width.is_finite() || !(MIN_WIDTH..=MAX_WIDTH).contains(&width) {
		return Err(errors::invalid_image_width(width, MIN_WIDTH, MAX_WIDTH));
	}

	let format_raw = input.format.unwrap_or("png");
	let format = ImageFormat::parse(format_raw)
		.ok_or_else(|| errors::invalid_image_format(&format_raw.to_lowercase()))?;

	let quality = js_round(input.quality.unwrap_or(DEFAULT_QUALITY)).clamp(1.0, 100.0);
	// A NaN quality or scale can't arrive through JSON; clamp it anyway.
	let quality = if quality.is_nan() {
		DEFAULT_QUALITY
	} else {
		quality
	};
	let scale = input
		.scale
		.unwrap_or(DEFAULT_SCALE)
		.clamp(MIN_SCALE, MAX_SCALE);
	let scale = if scale.is_nan() { DEFAULT_SCALE } else { scale };

	Ok(RenderRequest {
		html: html.to_string(),
		width: js_round(width) as u32,
		format,
		quality: quality as u8,
		scale,
	})
}

/// The request a template thumbnail renders: `renderAndStoreThumbnail`.
pub fn thumbnail_request(html: &str) -> Result<RenderRequest, reloop_service::ApiError> {
	parse_render_request(RenderInput {
		html: Some(html),
		width: Some(THUMBNAIL_WIDTH),
		format: Some("png"),
		..RenderInput::default()
	})
}

/// `isFullHtmlDocument`: `/<html[\s>]/i`.
pub fn is_full_html_document(html: &str) -> bool {
	let bytes = html.as_bytes();
	let mut from = 0;
	while let Some(pos) = find_ascii_ci(&bytes[from..], b"<html") {
		let after = from + pos + 5;
		match html[after..].chars().next() {
			Some(c) if c == '>' || is_js_whitespace(c) => return true,
			_ => from = after,
		}
	}
	false
}

fn find_ascii_ci(haystack: &[u8], needle: &[u8]) -> Option<usize> {
	haystack
		.windows(needle.len())
		.position(|w| w.eq_ignore_ascii_case(needle))
}

/// `wrapEmailHtml`: fragments get a minimal document `width` px wide so
/// Chromium screenshots the email canvas, not a collapsed empty page.
/// Byte-identical to the TS template.
pub fn wrap_email_html(html: &str, width: u32) -> String {
	if is_full_html_document(html) {
		return html.to_string();
	}
	format!(
		"<!DOCTYPE html>
<html>
<head>
<meta charset=\"utf-8\" />
<meta name=\"viewport\" content=\"width={width}, initial-scale=1\" />
<style>
  html, body {{ margin: 0; padding: 0; background: #ffffff; }}
  body {{ width: {width}px; }}
  img {{ max-width: 100%; height: auto; display: block; }}
  table {{ border-collapse: collapse; }}
</style>
</head>
<body>
{html}
</body>
</html>"
	)
}

/// `maxRenderHeight`: the tallest CSS height whose screenshot stays within
/// `MAX_RENDER_PIXELS` device pixels, at most `MAX_CSS_HEIGHT`.
pub fn max_render_height(width: u32, scale: f64) -> u32 {
	let by_budget = (MAX_RENDER_PIXELS / (f64::from(width) * scale * scale)).floor();
	by_budget.clamp(1.0, f64::from(MAX_CSS_HEIGHT)) as u32
}

/// JS `String.prototype.trim`: Unicode White_Space and line terminators plus
/// U+FEFF, but not U+0085 (which Rust's `trim` removes).
fn js_trim(value: &str) -> &str {
	value.trim_matches(is_js_whitespace)
}

fn is_js_whitespace(c: char) -> bool {
	c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// JS `Math.round`: halves round towards +∞.
fn js_round(value: f64) -> f64 {
	(value + 0.5).floor()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn input(html: &str) -> RenderInput<'_> {
		RenderInput {
			html: Some(html),
			..RenderInput::default()
		}
	}

	#[test]
	fn defaults_match_ts() {
		let r = parse_render_request(input("  <p>Hi</p>\n")).unwrap();
		assert_eq!(r.html, "<p>Hi</p>");
		assert_eq!(r.width, 640);
		assert_eq!(r.format, ImageFormat::Png);
		assert_eq!(r.quality, 80);
		assert_eq!(r.scale, 2.0);
	}

	#[test]
	fn rejects_empty_and_whitespace_html() {
		for html in ["", "   ", "\u{feff}\n\t"] {
			let e = parse_render_request(input(html)).unwrap_err();
			assert_eq!(e.status, 400);
			assert_eq!(e.body.message, "HTML is required");
		}
		assert_eq!(
			parse_render_request(RenderInput::default())
				.unwrap_err()
				.status,
			400
		);
	}

	#[test]
	fn byte_limit_counts_utf8_after_trim() {
		let ok = "é".repeat(MAX_HTML_BYTES / 2);
		assert!(parse_render_request(input(&ok)).is_ok());
		let too_big = format!("{ok}x");
		let e = parse_render_request(input(&too_big)).unwrap_err();
		assert_eq!(e.body.message, "HTML is too large");
		assert_eq!(
			e.body.why.as_deref(),
			Some("The HTML payload is 1000001 bytes, which exceeds the 1000000 byte limit.")
		);
	}

	#[test]
	fn width_quality_scale_and_format() {
		let r = parse_render_request(RenderInput {
			html: Some("<p>x</p>"),
			width: Some(600.5),
			format: Some("JPEG"),
			quality: Some(0.2),
			scale: Some(9.0),
		})
		.unwrap();
		assert_eq!(
			(r.width, r.format, r.quality, r.scale),
			(601, ImageFormat::Jpeg, 1, 3.0)
		);
		assert_eq!(
			parse_render_request(RenderInput {
				width: Some(199.0),
				..input("<p>x</p>")
			})
			.unwrap_err()
			.body
			.message,
			"Invalid image width"
		);
		let e = parse_render_request(RenderInput {
			format: Some("GIF"),
			..input("<p>x</p>")
		})
		.unwrap_err();
		assert_eq!(
			e.body.why.as_deref(),
			Some("Format \"gif\" is not supported.")
		);
	}

	#[test]
	fn detects_full_documents_like_the_ts_regex() {
		assert!(is_full_html_document("<!doctype html><HTML lang=en>"));
		assert!(is_full_html_document("<html>"));
		assert!(is_full_html_document("<p>x</p><html\n>"));
		assert!(!is_full_html_document("<htmlfoo>"));
		assert!(!is_full_html_document("<p>html</p>"));
		assert!(!is_full_html_document("<html"));
	}

	#[test]
	fn wraps_fragments_only() {
		assert_eq!(
			wrap_email_html("<html><body>x</body></html>", 640),
			"<html><body>x</body></html>"
		);
		let wrapped = wrap_email_html("<p>x</p>", 600);
		assert!(wrapped.starts_with("<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\" />"));
		assert!(
			wrapped.contains("<meta name=\"viewport\" content=\"width=600, initial-scale=1\" />")
		);
		assert!(wrapped.contains("  body { width: 600px; }\n"));
		assert!(wrapped.ends_with("<body>\n<p>x</p>\n</body>\n</html>"));
	}

	#[test]
	fn pixel_budget_matches_ts() {
		assert_eq!(max_render_height(640, 2.0), 8000);
		let h = max_render_height(2000, 3.0);
		assert_eq!(h, 1388);
		assert!(2000.0 * 3.0 * f64::from(h) * 3.0 <= MAX_RENDER_PIXELS);
		assert!(max_render_height(2000, 3.0) > 0);
	}

	#[test]
	fn content_types() {
		assert_eq!(ImageFormat::Png.content_type(), "image/png");
		assert_eq!(ImageFormat::Jpeg.content_type(), "image/jpeg");
		assert_eq!(ImageFormat::Webp.content_type(), "image/webp");
	}
}
