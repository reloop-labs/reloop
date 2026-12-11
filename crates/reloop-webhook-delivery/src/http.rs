//! HTTP to customer-controlled URLs, a port of `requestPinned` and
//! `postWebhook` (`packages/webhook-delivery/src/http-client.ts`).
//!
//! What every request gets:
//! - `https` only (plain `http` only when the caller allows it);
//! - ports 80 and 443 only, so a URL cannot probe Redis, SMTP or admin
//!   ports on a public host;
//! - every resolved address checked by [`crate::ssrf`], and the connection
//!   made to exactly those addresses ([`GuardedResolver`]), with TLS SNI and
//!   `Host` still the original hostname;
//! - no redirects (a 3xx comes back as is; following one means a new
//!   request, checked again), no proxy from the environment, certificates
//!   always verified;
//! - one deadline for the whole exchange (connect, headers and body), so a
//!   slow-drip server cannot hold a worker, and a cap on the body read.

use std::{
	net::{IpAddr, SocketAddr},
	sync::{Arc, OnceLock},
	time::{Duration, Instant},
};

use reqwest::{Method, Url, header::HeaderName, header::HeaderValue, redirect};

use crate::{
	constants::WEBHOOK_HTTP_TIMEOUT,
	resolve::{GuardedResolver, SsrfBlocked},
	ssrf::{classify_ip_addr, is_allowed, ssrf_private_allowed_by_env, strip_brackets},
};

/// Ports a customer URL may target unless the caller widens the list.
pub const PINNED_DEFAULT_ALLOWED_PORTS: &[u16] = &[80, 443];

/// Response cap for [`PinnedRequest`] when the caller sets none (10 MiB).
pub const PINNED_DEFAULT_MAX_BYTES: usize = 10 * 1024 * 1024;

/// Webhook response bodies are only stored truncated; read at most this.
pub const WEBHOOK_RESPONSE_MAX_BYTES: usize = 64 * 1024;

/// Ports a request may go to.
#[derive(Debug, Clone, Copy)]
pub enum AllowedPorts {
	Only(&'static [u16]),
	Any,
}

/// What to do with a body over `max_bytes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overflow {
	/// Fail with a `Network` error.
	Error,
	/// Stop reading and return the first `max_bytes` bytes.
	Truncate,
}

/// One request to a customer URL. Start from [`PinnedRequest::get`] or
/// [`PinnedRequest::post`] and adjust the fields.
#[derive(Debug, Clone)]
pub struct PinnedRequest {
	pub url: String,
	pub method: Method,
	/// Sent in order. A `Host` header is ignored: it always names the URL's host.
	pub headers: Vec<(String, String)>,
	pub body: Option<String>,
	/// Budget for the whole exchange.
	pub timeout: Duration,
	pub allow_http: bool,
	/// Loopback, RFC 1918 and unique-local targets. Defaults to
	/// [`ssrf_private_allowed_by_env`].
	pub allow_private: bool,
	pub max_bytes: usize,
	pub on_overflow: Overflow,
	pub allowed_ports: AllowedPorts,
}

impl PinnedRequest {
	pub fn get(url: impl Into<String>) -> Self {
		Self {
			url: url.into(),
			method: Method::GET,
			headers: Vec::new(),
			body: None,
			timeout: WEBHOOK_HTTP_TIMEOUT,
			allow_http: false,
			allow_private: ssrf_private_allowed_by_env(),
			max_bytes: PINNED_DEFAULT_MAX_BYTES,
			on_overflow: Overflow::Error,
			allowed_ports: AllowedPorts::Only(PINNED_DEFAULT_ALLOWED_PORTS),
		}
	}

	pub fn post(url: impl Into<String>, body: impl Into<String>) -> Self {
		Self {
			method: Method::POST,
			body: Some(body.into()),
			..Self::get(url)
		}
	}
}

/// A response, whatever its status.
#[derive(Debug, Clone)]
pub struct PinnedResponse {
	pub status: u16,
	/// Lowercase names in arrival order; repeated headers joined with `, `.
	pub headers: Vec<(String, String)>,
	/// The body as UTF-8 (invalid sequences replaced).
	pub body: String,
	pub body_bytes: Vec<u8>,
	/// Whether the body was cut at `max_bytes` ([`Overflow::Truncate`]).
	pub truncated: bool,
	pub duration_ms: u64,
	/// The address actually connected to.
	pub remote_addr: Option<SocketAddr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
	/// Refused by the guard (scheme, port, address) or DNS failed.
	Ssrf,
	Network,
	Timeout,
}

impl ErrorKind {
	/// `"ssrf"`, `"network"` or `"timeout"`, as stored by the TS worker.
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Ssrf => "ssrf",
			Self::Network => "network",
			Self::Timeout => "timeout",
		}
	}
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct PinnedError {
	pub kind: ErrorKind,
	/// Detailed reason. For `Network` it can describe the remote side
	/// (connection refused, TLS alert); see [`PinnedError::public_message`].
	pub message: String,
	pub duration_ms: u64,
}

impl PinnedError {
	/// A message safe to return to the API caller. The detailed ones are an
	/// oracle: refused vs. reset vs. TLS failure maps ports, and "address
	/// 10.1.2.3 is blocked" reveals what an internal hostname resolves to.
	/// Store `message` for operators; show this one to callers.
	pub fn public_message(&self) -> &str {
		let message = self.message.as_str();
		match self.kind {
			ErrorKind::Ssrf
				if message.starts_with("Outbound request to private/local IP address") =>
			{
				"Outbound request to a private or reserved address is blocked"
			}
			ErrorKind::Ssrf if message.starts_with("DNS lookup") => {
				"Could not resolve the endpoint's hostname to a public address"
			}
			// Other SSRF reasons (scheme, port, literal IPs) can echo the
			// address or URL back, so callers get one fixed sentence.
			ErrorKind::Ssrf => "The endpoint URL is not allowed",
			ErrorKind::Timeout => "The endpoint did not respond in time",
			ErrorKind::Network if message.starts_with("Response exceeds") => message,
			ErrorKind::Network => "Could not connect to the endpoint or read its response",
		}
	}
}

/// Clients reused across requests (connection pool, TLS setup). One per
/// `allow_private` value, so a connection opened under the relaxed policy is
/// never reused by a strict request.
pub struct PinnedClient {
	strict: reqwest::Client,
	relaxed: OnceLock<reqwest::Client>,
}

fn build_client(allow_private: bool) -> reqwest::Result<reqwest::Client> {
	reqwest::Client::builder()
		.dns_resolver(Arc::new(GuardedResolver { allow_private }))
		.redirect(redirect::Policy::none())
		// HTTP(S)_PROXY would make the proxy resolve the name, past the guard.
		.no_proxy()
		.connect_timeout(WEBHOOK_HTTP_TIMEOUT)
		// Send header names as written (`Reloop-Signature`), like Node.
		.http1_title_case_headers()
		.pool_idle_timeout(Duration::from_secs(30))
		.pool_max_idle_per_host(4)
		.build()
}

impl PinnedClient {
	pub fn new() -> reqwest::Result<Self> {
		Ok(Self {
			strict: build_client(false)?,
			relaxed: OnceLock::new(),
		})
	}

	/// The process-wide client.
	pub fn shared() -> &'static Self {
		static SHARED: OnceLock<PinnedClient> = OnceLock::new();
		SHARED.get_or_init(|| Self::new().expect("TLS backend failed to initialize"))
	}

	fn client(&self, allow_private: bool) -> &reqwest::Client {
		if !allow_private {
			return &self.strict;
		}
		self.relaxed
			.get_or_init(|| build_client(true).expect("TLS backend failed to initialize"))
	}

	/// `requestPinned`: makes one request under the rules in the module docs.
	pub async fn request(&self, mut input: PinnedRequest) -> Result<PinnedResponse, PinnedError> {
		let start = Instant::now();
		let elapsed = || start.elapsed().as_millis() as u64;
		let fail = |kind, message: String| PinnedError {
			kind,
			message,
			duration_ms: elapsed(),
		};

		let mut url =
			Url::parse(&input.url).map_err(|_| fail(ErrorKind::Network, "Invalid URL".into()))?;
		let scheme_ok = url.scheme() == "https" || (input.allow_http && url.scheme() == "http");
		if !scheme_ok {
			return Err(fail(ErrorKind::Ssrf, "Only HTTPS URLs are allowed".into()));
		}
		// Node's http.request ignores credentials in the URL; reqwest would
		// send them as Basic auth.
		let _ = url.set_username("");
		let _ = url.set_password(None);

		let port = url.port_or_known_default().unwrap_or(443);
		let env_opt_out = ssrf_private_allowed_by_env();
		let ports = if env_opt_out {
			AllowedPorts::Any
		} else {
			input.allowed_ports
		};
		if let AllowedPorts::Only(allowed) = ports
			&& !allowed.contains(&port)
		{
			let list: Vec<String> = allowed.iter().map(u16::to_string).collect();
			return Err(fail(
				ErrorKind::Ssrf,
				format!(
					"Outbound request to port {port} is blocked (allowed: {})",
					list.join(", ")
				),
			));
		}

		// IP literals never reach the resolver, so check them here. The url
		// crate has already normalized `0x7f.1`-style hosts to an address.
		let Some(host) = url.host_str() else {
			return Err(fail(ErrorKind::Ssrf, "Outbound request has no host".into()));
		};
		let literal = strip_brackets(host).parse::<IpAddr>().ok();
		if let Some(ip) = literal
			&& !is_allowed(classify_ip_addr(ip), input.allow_private)
		{
			return Err(fail(
				ErrorKind::Ssrf,
				format!("Outbound request to private/local IP address {ip} is blocked"),
			));
		}

		let mut request = self
			.client(input.allow_private)
			.request(input.method.clone(), url);
		for (name, value) in &input.headers {
			if name.eq_ignore_ascii_case("host") {
				continue;
			}
			let (Ok(name), Ok(value)) = (
				HeaderName::from_bytes(name.as_bytes()),
				HeaderValue::from_str(value),
			) else {
				return Err(fail(ErrorKind::Network, format!("Invalid header {name:?}")));
			};
			request = request.header(name, value);
		}
		if input.method == Method::POST {
			request = request.body(input.body.take().unwrap_or_default());
		}

		let exchange = async {
			let response = request.send().await?;
			read_response(response, &input).await
		};
		match tokio::time::timeout(input.timeout, exchange).await {
			Ok(Ok(mut response)) => {
				response.duration_ms = elapsed();
				Ok(response)
			}
			Ok(Err(ReadError::Http(error))) => Err(classify_error(&error, &input, elapsed())),
			Ok(Err(ReadError::TooLarge)) => Err(fail(
				ErrorKind::Network,
				format!("Response exceeds {} bytes", input.max_bytes),
			)),
			Err(_) => Err(fail(
				ErrorKind::Timeout,
				format!("Request timed out after {}ms", input.timeout.as_millis()),
			)),
		}
	}

	/// `postWebhook`: POSTs a signed webhook body. Always `https`, public
	/// addresses and ports 80/443, unless the local-development opt-out
	/// ([`ssrf_private_allowed_by_env`]) is on. The response is read up to
	/// [`WEBHOOK_RESPONSE_MAX_BYTES`] and truncated beyond that, so a large
	/// reply never turns a 2xx into a failure.
	pub async fn post_webhook(
		&self,
		url: &str,
		headers: Vec<(String, String)>,
		body: String,
		timeout: Option<Duration>,
	) -> Result<PinnedResponse, PinnedError> {
		let dev_opt_out = ssrf_private_allowed_by_env();
		let request = PinnedRequest {
			headers,
			timeout: timeout.unwrap_or(WEBHOOK_HTTP_TIMEOUT),
			allow_http: dev_opt_out,
			allow_private: dev_opt_out,
			max_bytes: WEBHOOK_RESPONSE_MAX_BYTES,
			on_overflow: Overflow::Truncate,
			..PinnedRequest::post(url, body)
		};
		self.request(request).await.map_err(|mut error| {
			if error.message == "Only HTTPS URLs are allowed" {
				error.message = "Only HTTPS webhook URLs are allowed".into();
			}
			error
		})
	}
}

enum ReadError {
	Http(reqwest::Error),
	TooLarge,
}

impl From<reqwest::Error> for ReadError {
	fn from(error: reqwest::Error) -> Self {
		Self::Http(error)
	}
}

/// Reads status, headers and up to `max_bytes` of body.
async fn read_response(
	mut response: reqwest::Response,
	input: &PinnedRequest,
) -> Result<PinnedResponse, ReadError> {
	let status = response.status().as_u16();
	let remote_addr = response.remote_addr();
	let mut headers: Vec<(String, String)> = Vec::new();
	for name in response.headers().keys() {
		let joined = response
			.headers()
			.get_all(name)
			.iter()
			.map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
			.collect::<Vec<_>>()
			.join(", ");
		headers.push((name.as_str().to_string(), joined));
	}

	// Reject early on an honest oversized Content-Length.
	if input.on_overflow == Overflow::Error
		&& response
			.content_length()
			.is_some_and(|len| len > input.max_bytes as u64)
	{
		return Err(ReadError::TooLarge);
	}

	let mut body = Vec::new();
	let mut truncated = false;
	if input.method != Method::HEAD {
		while let Some(chunk) = response.chunk().await? {
			let room = input.max_bytes - body.len();
			if chunk.len() > room {
				if input.on_overflow == Overflow::Error {
					return Err(ReadError::TooLarge);
				}
				body.extend_from_slice(&chunk[..room]);
				truncated = true;
				break;
			}
			body.extend_from_slice(&chunk);
		}
	}
	Ok(PinnedResponse {
		status,
		headers,
		body: String::from_utf8_lossy(&body).into_owned(),
		body_bytes: body,
		truncated,
		duration_ms: 0,
		remote_addr,
	})
}

/// Maps a reqwest failure to the TS error kinds. A refusal from the
/// resolver arrives wrapped in connect errors; find it in the chain.
fn classify_error(error: &reqwest::Error, input: &PinnedRequest, duration_ms: u64) -> PinnedError {
	let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
	while let Some(current) = source {
		if let Some(blocked) = current.downcast_ref::<SsrfBlocked>() {
			return PinnedError {
				kind: ErrorKind::Ssrf,
				message: blocked.0.clone(),
				duration_ms,
			};
		}
		source = current.source();
	}
	if error.is_timeout() {
		return PinnedError {
			kind: ErrorKind::Timeout,
			message: format!("Request timed out after {}ms", input.timeout.as_millis()),
			duration_ms,
		};
	}
	// The URL is the caller's own; drop it to keep the message short.
	let mut message = error.to_string();
	if let Some(url) = error.url() {
		message = message.replace(&format!(" ({url})"), "");
	}
	let mut source = std::error::Error::source(error);
	while let Some(cause) = source {
		message = format!("{message}: {cause}");
		source = cause.source();
	}
	PinnedError {
		kind: ErrorKind::Network,
		message,
		duration_ms,
	}
}

#[cfg(test)]
mod tests {
	use tokio::{
		io::{AsyncReadExt, AsyncWriteExt},
		net::TcpListener,
	};

	use super::*;

	/// A one-shot HTTP server on 127.0.0.1 that answers with `response` and
	/// returns the raw request it received.
	async fn server(response: Vec<u8>) -> (u16, tokio::task::JoinHandle<String>) {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let port = listener.local_addr().unwrap().port();
		let handle = tokio::spawn(async move {
			let (mut socket, _) = listener.accept().await.unwrap();
			let mut request = Vec::new();
			let mut buf = [0u8; 4096];
			// Read the head, then the body by Content-Length.
			loop {
				let n = socket.read(&mut buf).await.unwrap();
				request.extend_from_slice(&buf[..n]);
				let text = String::from_utf8_lossy(&request).to_string();
				if let Some(end) = text.find("\r\n\r\n") {
					let length = text
						.lines()
						.find_map(|l| {
							l.to_ascii_lowercase()
								.strip_prefix("content-length: ")
								.map(|v| v.trim().parse::<usize>().unwrap())
						})
						.unwrap_or(0);
					if request.len() >= end + 4 + length {
						break;
					}
				}
				if n == 0 {
					break;
				}
			}
			let _ = socket.write_all(&response).await;
			let _ = socket.shutdown().await;
			String::from_utf8_lossy(&request).to_string()
		});
		(port, handle)
	}

	/// Local-target request: what a dev stack with the opt-out gets.
	fn local(url: String) -> PinnedRequest {
		PinnedRequest {
			allow_http: true,
			allow_private: true,
			allowed_ports: AllowedPorts::Any,
			timeout: Duration::from_secs(5),
			..PinnedRequest::get(url)
		}
	}

	#[tokio::test]
	async fn refuses_scheme_port_and_private_literals_before_connecting() {
		let client = PinnedClient::new().unwrap();
		let cases = [
			("http://example.com/", "Only HTTPS URLs are allowed"),
			("ftp://example.com/", "Only HTTPS URLs are allowed"),
			(
				"https://example.com:6379/",
				"Outbound request to port 6379 is blocked (allowed: 80, 443)",
			),
			(
				"https://127.0.0.1/",
				"Outbound request to private/local IP address 127.0.0.1 is blocked",
			),
			(
				"https://0x7f.1/",
				"Outbound request to private/local IP address 127.0.0.1 is blocked",
			),
			(
				"https://2130706433/",
				"Outbound request to private/local IP address 127.0.0.1 is blocked",
			),
			(
				"https://[::ffff:a9fe:a9fe]/",
				"Outbound request to private/local IP address ::ffff:169.254.169.254 is blocked",
			),
			(
				"https://[64:ff9b::a9fe:a9fe]/",
				"Outbound request to private/local IP address 64:ff9b::a9fe:a9fe is blocked",
			),
			(
				"https://169.254.169.254/latest/meta-data",
				"Outbound request to private/local IP address 169.254.169.254 is blocked",
			),
		];
		for (url, message) in cases {
			let error = client.request(PinnedRequest::get(url)).await.unwrap_err();
			assert_eq!(error.kind, ErrorKind::Ssrf, "{url}");
			assert_eq!(error.message, message, "{url}");
		}
		let error = client
			.request(PinnedRequest::get("not a url"))
			.await
			.unwrap_err();
		assert_eq!(
			(error.kind, error.message.as_str()),
			(ErrorKind::Network, "Invalid URL")
		);
		// Metadata stays blocked even when private targets are allowed.
		let error = client
			.request(local("http://169.254.169.254/".into()))
			.await
			.unwrap_err();
		assert_eq!(error.kind, ErrorKind::Ssrf);
	}

	#[tokio::test]
	async fn names_resolving_to_private_addresses_are_refused_at_connect() {
		let (port, _server) =
			server(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec()).await;
		let request = PinnedRequest {
			allow_private: false,
			..local(format!("http://localhost:{port}/"))
		};
		let error = PinnedClient::new()
			.unwrap()
			.request(request)
			.await
			.unwrap_err();
		assert_eq!(error.kind, ErrorKind::Ssrf, "{error:?}");
		assert!(
			error
				.message
				.starts_with("Outbound request to private/local IP address"),
			"{}",
			error.message
		);
		// Callers do not learn what the name resolved to.
		assert_eq!(
			error.public_message(),
			"Outbound request to a private or reserved address is blocked"
		);
	}

	#[tokio::test]
	async fn posts_with_the_original_host_and_header_names() {
		let (port, server) = server(
			b"HTTP/1.1 201 Created\r\nX-Reply: a\r\nX-Reply: b\r\nContent-Length: 2\r\n\r\nok"
				.to_vec(),
		)
		.await;
		let request = PinnedRequest {
			method: Method::POST,
			body: Some("{\"a\":1}".into()),
			headers: vec![
				("Reloop-Signature".into(), "t=1,v1=ab".into()),
				("Host".into(), "evil.example".into()),
			],
			..local(format!("http://user:pass@localhost:{port}/hook?x=1"))
		};
		let response = PinnedClient::new().unwrap().request(request).await.unwrap();
		assert_eq!(response.status, 201);
		assert_eq!(response.body, "ok");
		assert!(!response.truncated);
		assert!(
			response
				.headers
				.contains(&("x-reply".into(), "a, b".into()))
		);
		assert!(response.remote_addr.unwrap().ip().is_loopback());
		let raw = server.await.unwrap();
		assert!(raw.starts_with("POST /hook?x=1 HTTP/1.1\r\n"), "{raw}");
		assert!(
			raw.contains(&format!("\r\nHost: localhost:{port}\r\n")),
			"{raw}"
		);
		assert!(raw.contains("\r\nReloop-Signature: t=1,v1=ab\r\n"), "{raw}");
		assert!(!raw.to_ascii_lowercase().contains("evil.example"), "{raw}");
		assert!(!raw.to_ascii_lowercase().contains("authorization"), "{raw}");
		assert!(raw.ends_with("{\"a\":1}"), "{raw}");
	}

	#[tokio::test]
	async fn redirects_are_returned_not_followed() {
		let (port, _server) = server(
			b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/\r\nContent-Length: 0\r\n\r\n"
				.to_vec(),
		)
		.await;
		let response = PinnedClient::new()
			.unwrap()
			.request(local(format!("http://127.0.0.1:{port}/")))
			.await
			.unwrap();
		assert_eq!(response.status, 302);
	}

	#[tokio::test]
	async fn body_cap_errors_or_truncates() {
		let big = |declared: bool| {
			let body = "x".repeat(100);
			let head = if declared {
				format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len())
			} else {
				"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_string()
			};
			format!("{head}{body}").into_bytes()
		};
		let client = PinnedClient::new().unwrap();
		for declared in [true, false] {
			let (port, _server) = server(big(declared)).await;
			let error = client
				.request(PinnedRequest {
					max_bytes: 10,
					..local(format!("http://127.0.0.1:{port}/"))
				})
				.await
				.unwrap_err();
			assert_eq!(error.kind, ErrorKind::Network);
			assert_eq!(error.message, "Response exceeds 10 bytes");
			assert_eq!(error.public_message(), "Response exceeds 10 bytes");

			let (port, _server) = server(big(declared)).await;
			let response = client
				.request(PinnedRequest {
					max_bytes: 10,
					on_overflow: Overflow::Truncate,
					..local(format!("http://127.0.0.1:{port}/"))
				})
				.await
				.unwrap();
			assert_eq!(response.body, "x".repeat(10));
			assert!(response.truncated);
		}
	}

	#[tokio::test]
	async fn one_deadline_covers_the_whole_exchange() {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let port = listener.local_addr().unwrap().port();
		// Accepts, sends headers, then drips the body forever.
		let _server = tokio::spawn(async move {
			let (mut socket, _) = listener.accept().await.unwrap();
			let mut buf = [0u8; 4096];
			let _ = socket.read(&mut buf).await;
			let _ = socket
				.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n")
				.await;
			loop {
				if socket.write_all(b"x").await.is_err() {
					break;
				}
				tokio::time::sleep(Duration::from_millis(50)).await;
			}
		});
		let error = PinnedClient::new()
			.unwrap()
			.request(PinnedRequest {
				timeout: Duration::from_millis(300),
				..local(format!("http://127.0.0.1:{port}/"))
			})
			.await
			.unwrap_err();
		assert_eq!(error.kind, ErrorKind::Timeout);
		assert_eq!(error.message, "Request timed out after 300ms");
	}

	#[tokio::test]
	async fn network_failures_are_summarized_for_callers() {
		// Nothing listens on this port.
		let port = {
			let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
			listener.local_addr().unwrap().port()
		};
		let error = PinnedClient::new()
			.unwrap()
			.request(local(format!("http://127.0.0.1:{port}/")))
			.await
			.unwrap_err();
		assert_eq!(error.kind, ErrorKind::Network);
		assert_eq!(
			error.public_message(),
			"Could not connect to the endpoint or read its response"
		);
	}

	#[tokio::test]
	async fn post_webhook_requires_https_without_the_dev_opt_out() {
		let error = PinnedClient::shared()
			.post_webhook("http://example.com/", Vec::new(), "{}".into(), None)
			.await
			.unwrap_err();
		assert_eq!(error.message, "Only HTTPS webhook URLs are allowed");
	}
}
