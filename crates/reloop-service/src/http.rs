//! Outbound HTTP. Every client sends a User-Agent: Reloop services reject
//! requests without one (`requireUserAgentPlugin`), and reqwest, unlike
//! Bun's `fetch`, sends none by default.

use std::time::Duration;

use crate::config::is_explicit_development;

pub const USER_AGENT: &str = concat!("reloop-service/", env!("CARGO_PKG_VERSION"));

/// Client for calls to other Reloop services (e.g. the auth service).
/// Local stacks use mkcert certificates, so certificate checks are skipped
/// only when `NODE_ENV=development` is set explicitly.
pub fn client() -> reqwest::Result<reqwest::Client> {
	builder()
		.danger_accept_invalid_certs(is_explicit_development())
		.build()
}

/// Client builder with the User-Agent and a 10 second timeout.
pub fn builder() -> reqwest::ClientBuilder {
	reqwest::Client::builder()
		.user_agent(USER_AGENT)
		.timeout(Duration::from_secs(10))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test]
	async fn sends_a_user_agent() {
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
		let addr = listener.local_addr().unwrap();
		let server = tokio::spawn(async move {
			use tokio::io::{AsyncReadExt, AsyncWriteExt};
			let (mut socket, _) = listener.accept().await.unwrap();
			let mut buf = vec![0u8; 4096];
			let n = socket.read(&mut buf).await.unwrap();
			socket
				.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
				.await
				.unwrap();
			String::from_utf8_lossy(&buf[..n]).to_lowercase()
		});
		client()
			.unwrap()
			.get(format!("http://{addr}/"))
			.send()
			.await
			.unwrap();
		let request = server.await.unwrap();
		assert!(
			request.contains(&format!("user-agent: {USER_AGENT}")),
			"{request}"
		);
	}
}
