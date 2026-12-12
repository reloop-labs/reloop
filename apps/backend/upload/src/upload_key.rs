//! Pure helpers for storage keys and filenames.

use std::sync::LazyLock;

use regex::Regex;

static UPLOAD_KEY: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?:^|/)(uploads/\d{4}/\d{2}/[A-Za-z0-9._-]+)$").unwrap());

/// Storage key (`uploads/YYYY/MM/<id>.<ext>`) from a raw key or public URL.
pub fn parse_upload_object_key(path: &str) -> Option<String> {
	let trimmed = path.trim().split('?').next().unwrap_or_default();
	let without_app_prefix = trimmed.strip_prefix("/app/").unwrap_or(trimmed);
	UPLOAD_KEY
		.captures(without_app_prefix)
		.and_then(|c| c.get(1))
		.map(|m| m.as_str().to_string())
}

/// Replaces anything outside `[a-zA-Z0-9._-]` with `_` (one per UTF-16 unit,
/// like the JavaScript original), drops leading dots and caps at 255.
pub fn sanitize_filename(filename: &str) -> String {
	let mut sanitized = String::with_capacity(filename.len());
	for c in filename.chars() {
		if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
			sanitized.push(c);
		} else {
			sanitized.extend(std::iter::repeat_n('_', c.len_utf16()));
		}
	}
	let mut sanitized = sanitized.trim_start_matches('.').to_string();
	sanitized.truncate(255);
	sanitized
}

/// Lowercased extension after the last dot, or `bin`. Only 1-16 ASCII
/// letters/digits are kept, so a crafted filename (`a.png/../x`) can never
/// put `/` or `..` into a storage key.
pub fn extension(filename: &str) -> String {
	match filename.rsplit_once('.') {
		Some((_, ext))
			if (1..=16).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric()) =>
		{
			ext.to_ascii_lowercase()
		}
		_ => "bin".to_string(),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_keys_and_urls() {
		let key = "uploads/2025/12/abc123.png";
		assert_eq!(parse_upload_object_key(key).as_deref(), Some(key));
		assert_eq!(
			parse_upload_object_key(&format!("https://s3.reloop.sh/reloop-uploads/{key}?x=1"))
				.as_deref(),
			Some(key)
		);
		// `S3_PUBLIC_URL` style: no bucket in the path.
		assert_eq!(
			parse_upload_object_key(&format!("https://files.example.com/{key}")).as_deref(),
			Some(key)
		);
		assert_eq!(
			parse_upload_object_key(&format!("/app/{key}")).as_deref(),
			Some(key)
		);
		assert_eq!(parse_upload_object_key("uploads/2025/12/../../etc"), None);
		assert_eq!(parse_upload_object_key("nope"), None);
	}

	#[test]
	fn sanitizes_like_javascript() {
		assert_eq!(sanitize_filename("my photo (1).png"), "my_photo__1_.png");
		assert_eq!(sanitize_filename("..hidden"), "hidden");
		assert_eq!(sanitize_filename("😀.png"), "__.png");
		assert_eq!(sanitize_filename(&"a".repeat(300)).len(), 255);
	}

	#[test]
	fn extensions() {
		assert_eq!(extension("a.PNG"), "png");
		assert_eq!(extension("archive.tar.gz"), "gz");
		assert_eq!(extension("noext"), "bin");
		assert_eq!(extension("trailing."), "bin");
		assert_eq!(extension(".png"), "png");
		assert_eq!(extension("a.png/../../x"), "bin");
		assert_eq!(extension("a.p%2fng"), "bin");
		assert_eq!(extension(&format!("a.{}", "x".repeat(17))), "bin");
	}
}
