//! `fetchHttpsText` (`lib/fetch-https.ts`) on top of the shared
//! [`PinnedClient`]: HTTPS on the default port only, no credentials, no
//! internal hosts, every resolved address public and pinned, 256 KB and 4 s
//! per hop, at most 2 redirects, each one checked again as a new request.
//!
//! The URL comes from the target's DNS, so nothing about the far side is
//! echoed back except the status line's outcome and the content type.

use std::{future::Future, time::Duration};

use reloop_dns::filter::is_blocked_hostname;
use reloop_webhook_delivery::http::{
	AllowedPorts, ErrorKind, Overflow, PinnedClient, PinnedError, PinnedRequest, PinnedResponse,
};
use reqwest::Url;

pub const MAX_BYTES: usize = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(4);
const MAX_REDIRECTS: usize = 2;
const REDIRECTS: [u16; 5] = [301, 302, 303, 307, 308];

/// One pinned request; [`PinnedClient`] in production, fixtures in tests.
pub trait Transport: Sync {
	fn send(
		&self,
		request: PinnedRequest,
	) -> impl Future<Output = Result<PinnedResponse, PinnedError>> + Send;
}

impl Transport for PinnedClient {
	fn send(
		&self,
		request: PinnedRequest,
	) -> impl Future<Output = Result<PinnedResponse, PinnedError>> + Send {
		self.request(request)
	}
}

/// A GET for an anonymous tool: public addresses only (whatever the local
/// development opt-out says), ports 80/443.
pub fn tool_request(url: &str, timeout: Duration, max_bytes: usize) -> PinnedRequest {
	let mut request = PinnedRequest::get(url);
	request.timeout = timeout;
	request.allow_private = false;
	request.allow_http = false;
	request.max_bytes = max_bytes;
	request.allowed_ports = AllowedPorts::Only(&[443]);
	request
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
	pub ok: bool,
	pub status: u16,
	pub content_type: String,
	pub body: String,
	pub error: Option<String>,
}

fn fail(error: &str, status: u16, content_type: &str) -> Fetched {
	Fetched {
		ok: false,
		status,
		content_type: content_type.to_string(),
		body: String::new(),
		error: Some(error.to_string()),
	}
}

fn header<'a>(response: &'a PinnedResponse, name: &str) -> Option<&'a str> {
	response
		.headers
		.iter()
		.find(|(key, _)| key == name)
		.map(|(_, value)| value.as_str())
}

/// The TS messages for a refused or failed request. The shared client
/// resolves and checks the address itself, so its refusal stands for the
/// TS lookup and private-address checks.
fn failure_message(error: &PinnedError) -> &'static str {
	match error.kind {
		ErrorKind::Ssrf if error.message.starts_with("DNS lookup") => {
			"Could not resolve the hostname."
		}
		ErrorKind::Ssrf => "Host resolved to a private or blocked address.",
		ErrorKind::Timeout => "Request timed out.",
		ErrorKind::Network => "Could not fetch URL.",
	}
}

/// `fetchHttpsText(url)`.
pub async fn fetch_https_text<T: Transport>(transport: &T, raw_url: &str) -> Fetched {
	let mut url = raw_url.to_string();
	for redirects_left in (0..=MAX_REDIRECTS).rev() {
		let Ok(parsed) = Url::parse(&url) else {
			return fail("URL must use HTTPS.", 0, "");
		};
		if parsed.scheme() != "https" {
			return fail("URL must use HTTPS.", 0, "");
		}
		// The URL comes from the target's DNS: honouring its port would let
		// anyone point us at host:port pairs and read back the outcome.
		if parsed.port().is_some_and(|port| port != 443) {
			return fail("Only the default HTTPS port (443) is allowed.", 0, "");
		}
		if !parsed.username().is_empty() || parsed.password().is_some() {
			return fail("URLs with credentials are not allowed.", 0, "");
		}
		if is_blocked_hostname(parsed.host_str().unwrap_or("")) {
			return fail("That host is not allowed.", 0, "");
		}

		let mut request = tool_request(parsed.as_str(), TIMEOUT, MAX_BYTES + 1);
		// Read one byte past the cap so an oversized body still reports its
		// status and content type, as TS did.
		request.on_overflow = Overflow::Truncate;
		request.headers = vec![
			(
				"accept".into(),
				"image/svg+xml,application/pem-certificate-chain,*/*".into(),
			),
			("user-agent".into(), "Reloop-Tools-BIMI/1.0".into()),
		];
		let response = match transport.send(request).await {
			Ok(response) => response,
			Err(error) => {
				tracing::debug!(kind = error.kind.as_str(), "BIMI fetch failed");
				return fail(failure_message(&error), 0, "");
			}
		};

		if REDIRECTS.contains(&response.status) {
			let next =
				header(&response, "location").and_then(|location| parsed.join(location).ok());
			match next {
				Some(next) if redirects_left > 0 => {
					url = next.to_string();
					continue;
				}
				_ if header(&response, "location").is_none() || redirects_left == 0 => {
					return fail(
						"Too many redirects or missing Location header.",
						response.status,
						"",
					);
				}
				_ => return fail("Could not fetch URL.", 0, ""),
			}
		}

		let content_type = header(&response, "content-type")
			.unwrap_or("")
			.split(';')
			.next()
			.unwrap_or("")
			.trim()
			.to_lowercase();
		if response.body_bytes.len() > MAX_BYTES {
			return fail(
				&format!("Response exceeded {MAX_BYTES} bytes."),
				response.status,
				&content_type,
			);
		}
		let ok = (200..300).contains(&response.status);
		return Fetched {
			ok,
			status: response.status,
			content_type,
			body: response.body,
			error: (!ok).then(|| format!("HTTP {}", response.status)),
		};
	}
	fail("Too many redirects or missing Location header.", 0, "")
}

#[cfg(test)]
pub mod tests {
	use std::{collections::HashMap, sync::Mutex};

	use super::*;

	/// URL → response (or error). Records the requests made.
	#[derive(Default)]
	pub struct FakeTransport {
		pub responses: HashMap<String, Result<PinnedResponse, PinnedError>>,
		pub requests: Mutex<Vec<PinnedRequest>>,
	}

	pub fn response(status: u16, headers: &[(&str, &str)], body: &str) -> PinnedResponse {
		PinnedResponse {
			status,
			headers: headers
				.iter()
				.map(|(k, v)| (k.to_string(), v.to_string()))
				.collect(),
			body: body.to_string(),
			body_bytes: body.as_bytes().to_vec(),
			truncated: false,
			duration_ms: 1,
			remote_addr: None,
		}
	}

	pub fn error(kind: ErrorKind, message: &str) -> PinnedError {
		PinnedError {
			kind,
			message: message.into(),
			duration_ms: 1,
		}
	}

	impl Transport for FakeTransport {
		fn send(
			&self,
			request: PinnedRequest,
		) -> impl Future<Output = Result<PinnedResponse, PinnedError>> + Send {
			let found = self
				.responses
				.get(&request.url)
				.cloned()
				.unwrap_or_else(|| Err(error(ErrorKind::Network, "connection refused")));
			self.requests.lock().unwrap().push(request);
			async move { found }
		}
	}

	#[tokio::test]
	async fn refuses_before_any_request() {
		let transport = FakeTransport::default();
		for (url, want) in [
			("http://x.com/a.svg", "URL must use HTTPS."),
			(
				"https://x.com:8443/a.svg",
				"Only the default HTTPS port (443) is allowed.",
			),
			(
				"https://u:p@x.com/a.svg",
				"URLs with credentials are not allowed.",
			),
			("https://localhost/a.svg", "That host is not allowed."),
			("https://redis/a.svg", "That host is not allowed."),
			("https://10.0.0.1/a.svg", "That host is not allowed."),
			("https://[::1]/a.svg", "That host is not allowed."),
			(
				"https://metadata.google.internal/",
				"That host is not allowed.",
			),
		] {
			assert_eq!(
				fetch_https_text(&transport, url).await.error.as_deref(),
				Some(want),
				"{url}"
			);
		}
		assert!(transport.requests.lock().unwrap().is_empty());
		// :443 spelled out is the default port.
		let fetched = fetch_https_text(&transport, "https://x.com:443/a.svg").await;
		assert_eq!(fetched.error.as_deref(), Some("Could not fetch URL."));
	}

	#[tokio::test]
	async fn follows_two_redirects_and_rechecks_each() {
		let mut transport = FakeTransport::default();
		transport.responses.insert(
			"https://a.com/logo.svg".into(),
			Ok(response(302, &[("location", "/next.svg")], "")),
		);
		transport.responses.insert(
			"https://a.com/next.svg".into(),
			Ok(response(
				301,
				&[("location", "https://cdn.b.com/final.svg")],
				"",
			)),
		);
		transport.responses.insert(
			"https://cdn.b.com/final.svg".into(),
			Ok(response(
				200,
				&[("content-type", "Image/SVG+xml; charset=utf-8")],
				"<svg/>",
			)),
		);
		let fetched = fetch_https_text(&transport, "https://a.com/logo.svg").await;
		assert!(fetched.ok);
		assert_eq!(fetched.content_type, "image/svg+xml");
		assert_eq!(fetched.body, "<svg/>");
		{
			let requests = transport.requests.lock().unwrap();
			assert_eq!(requests.len(), 3);
			assert!(
				requests
					.iter()
					.all(|r| !r.allow_private && r.max_bytes == MAX_BYTES + 1)
			);
		}

		// A third redirect is refused; so is a hop to an internal host.
		transport.responses.insert(
			"https://cdn.b.com/final.svg".into(),
			Ok(response(307, &[("location", "https://c.com/x.svg")], "")),
		);
		let fetched = fetch_https_text(&transport, "https://a.com/logo.svg").await;
		assert_eq!(
			fetched.error.as_deref(),
			Some("Too many redirects or missing Location header.")
		);
		assert_eq!(fetched.status, 307);
		transport.responses.insert(
			"https://a.com/logo.svg".into(),
			Ok(response(302, &[("location", "https://127.0.0.1/x")], "")),
		);
		let fetched = fetch_https_text(&transport, "https://a.com/logo.svg").await;
		assert_eq!(fetched.error.as_deref(), Some("That host is not allowed."));
	}

	#[tokio::test]
	async fn maps_failures_and_caps_bodies() {
		let mut transport = FakeTransport::default();
		transport.responses.insert(
			"https://big.com/".into(),
			Ok(response(
				200,
				&[("content-type", "image/svg+xml")],
				&"x".repeat(MAX_BYTES + 1),
			)),
		);
		transport.responses.insert(
			"https://private.com/".into(),
			Err(error(
				ErrorKind::Ssrf,
				"Outbound request to private/local IP address 10.0.0.1 is blocked",
			)),
		);
		transport.responses.insert(
			"https://nx.com/".into(),
			Err(error(ErrorKind::Ssrf, "DNS lookup failed for nx.com")),
		);
		transport.responses.insert(
			"https://slow.com/".into(),
			Err(error(ErrorKind::Timeout, "Request timed out after 4000ms")),
		);
		transport.responses.insert(
			"https://missing.com/".into(),
			Ok(response(404, &[("content-type", "text/html")], "nope")),
		);
		let big = fetch_https_text(&transport, "https://big.com/").await;
		assert_eq!(
			big.error.as_deref(),
			Some("Response exceeded 262144 bytes.")
		);
		assert_eq!(big.content_type, "image/svg+xml");
		assert!(big.body.is_empty());
		let errors = [
			(
				"https://private.com/",
				"Host resolved to a private or blocked address.",
			),
			("https://nx.com/", "Could not resolve the hostname."),
			("https://slow.com/", "Request timed out."),
			("https://missing.com/", "HTTP 404"),
		];
		for (url, want) in errors {
			assert_eq!(
				fetch_https_text(&transport, url).await.error.as_deref(),
				Some(want),
				"{url}"
			);
		}
	}
}
