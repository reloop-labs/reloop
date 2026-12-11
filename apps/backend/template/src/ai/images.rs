//! Reference images for the vision models (`loadImageParts`). Attachment
//! URLs come from the client, so every fetch goes through the shared SSRF
//! guard (`PinnedClient`): HTTPS only, ports 80/443, DNS pinned to public
//! addresses, no redirects followed, size-capped while reading, one deadline.
//! Only real PNG/JPEG/GIF/WebP bytes (by magic number) are passed on.

use futures_util::future::join_all;
use reloop_webhook_delivery::http::{AllowedPorts, Overflow, PinnedClient, PinnedRequest};

use super::{guard::AI_LIMITS, llm::ImagePart};

/// What image fetches may reach. Production is [`ImagePolicy::strict`];
/// tests widen it to reach a local server.
#[derive(Debug, Clone, Copy)]
pub struct ImagePolicy {
	pub allow_http: bool,
	pub allow_private: bool,
	pub any_port: bool,
}

impl ImagePolicy {
	/// HTTPS to public addresses on 80/443 (private ranges only when the
	/// operator opted in with `SSRF_ALLOW_PRIVATE`, as everywhere else).
	pub fn strict() -> Self {
		Self {
			allow_http: false,
			allow_private: reloop_webhook_delivery::ssrf::ssrf_private_allowed_by_env(),
			any_port: false,
		}
	}
}

/// Magic bytes, so a server can't pass off HTML or JSON as an image.
pub fn sniff_image_type(bytes: &[u8]) -> Option<&'static str> {
	if bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) {
		Some("image/png")
	} else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
		Some("image/jpeg")
	} else if bytes.starts_with(b"GIF8") {
		Some("image/gif")
	} else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
		Some("image/webp")
	} else {
		None
	}
}

async fn fetch_one(policy: ImagePolicy, url: String) -> Option<ImagePart> {
	let mut request = PinnedRequest::get(url);
	request.timeout = AI_LIMITS.image_fetch_timeout;
	request.max_bytes = AI_LIMITS.max_image_bytes;
	request.on_overflow = Overflow::Error;
	request.allow_http = policy.allow_http;
	request.allow_private = policy.allow_private;
	if policy.any_port {
		request.allowed_ports = AllowedPorts::Any;
	}
	request.headers = vec![("accept".into(), AI_LIMITS.image_types.join(", "))];
	let response = match PinnedClient::shared().request(request).await {
		Ok(response) => response,
		Err(error) => {
			// Blocked, too large or unreachable: skip this image. The URL is
			// the caller's; it is not logged.
			tracing::info!(kind = error.kind.as_str(), "Reference image skipped");
			return None;
		}
	};
	if !(200..300).contains(&response.status) || response.body_bytes.is_empty() {
		return None;
	}
	let media_type = sniff_image_type(&response.body_bytes)?;
	Some(ImagePart {
		bytes: response.body_bytes,
		media_type,
	})
}

/// Fetches up to `max` images at once; failures are skipped, order is kept.
pub async fn load_image_parts(policy: ImagePolicy, urls: &[String], max: usize) -> Vec<ImagePart> {
	let fetches = urls
		.iter()
		.take(max)
		.map(|url| fetch_one(policy, url.clone()));
	join_all(fetches).await.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn sniffs_only_real_images() {
		assert_eq!(
			sniff_image_type(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0]),
			Some("image/png")
		);
		assert_eq!(
			sniff_image_type(&[0xff, 0xd8, 0xff, 0xe0]),
			Some("image/jpeg")
		);
		assert_eq!(sniff_image_type(b"GIF89a"), Some("image/gif"));
		assert_eq!(
			sniff_image_type(b"RIFF\0\0\0\0WEBPVP8 "),
			Some("image/webp")
		);
		assert_eq!(sniff_image_type(b"RIFF\0\0\0\0WAVE"), None);
		assert_eq!(sniff_image_type(b"<html>"), None);
		assert_eq!(sniff_image_type(b""), None);
	}

	#[tokio::test]
	async fn the_strict_policy_never_reaches_private_or_plain_http_targets() {
		let policy = ImagePolicy {
			allow_private: false,
			..ImagePolicy::strict()
		};
		let urls = [
			"http://example.com/a.png".to_string(),
			"https://127.0.0.1/a.png".to_string(),
			"https://169.254.169.254/latest/meta-data".to_string(),
			"https://[::1]/a.png".to_string(),
			"https://localhost:6379/a.png".to_string(),
			"file:///etc/passwd".to_string(),
		];
		assert!(load_image_parts(policy, &urls, 10).await.is_empty());
	}
}
