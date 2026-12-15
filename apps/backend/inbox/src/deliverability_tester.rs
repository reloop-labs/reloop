//! `lib/deliverability-tester.ts`: inbound mail addressed to a deliverability
//! tester alias (`+test-<hex>` or `test-<hex>@`) is forwarded, raw, to the
//! tools service's `/api/tools/v1/deliverability-test/inject`.

use std::{sync::LazyLock, time::Duration};

use regex::Regex;
use reloop_service::scope::js_trim;

use crate::{config::SERVICE_USER_AGENT, state::AppState};

/// `TESTER_PLUS_TAG`: `/\+test-[a-f0-9]{6,}\b/i` (JS `\b` is ASCII).
static TESTER_PLUS_TAG: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)\+test-[a-f0-9]{6,}(?-u:\b)").expect("valid regex"));
/// `TESTER_LOCAL_PART`: `/^test-[a-f0-9]{6,}$/i`.
static TESTER_LOCAL_PART: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)^test-[a-f0-9]{6,}$").expect("valid regex"));
/// `TESTER_PLUS_IN_MIME`: `/\+test-[a-f0-9]{6,}@/i`.
static TESTER_PLUS_IN_MIME: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)\+test-[a-f0-9]{6,}@").expect("valid regex"));
/// The `/\r?\n\r?\n/` the header block ends at.
static BLANK_LINE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"\r?\n\r?\n").expect("valid regex"));

/// `AbortSignal.timeout(15_000)`.
const INJECT_TIMEOUT: Duration = Duration::from_secs(15);

/// `isDeliverabilityTesterRecipient`.
pub fn is_deliverability_tester_recipient(address: &str) -> bool {
	let local_part = js_trim(address.split('@').next().unwrap_or(""));
	if local_part.is_empty() {
		return false;
	}
	TESTER_PLUS_TAG.is_match(local_part) || TESTER_LOCAL_PART.is_match(local_part)
}

/// `shouldForwardToDeliverabilityTester`.
pub fn should_forward_to_deliverability_tester(raw_message: &str, recipients: &[String]) -> bool {
	if recipients
		.iter()
		.any(|recipient| is_deliverability_tester_recipient(recipient))
	{
		return true;
	}
	let header_block = BLANK_LINE
		.split(raw_message)
		.next()
		.filter(|block| !block.is_empty())
		.unwrap_or(raw_message);
	TESTER_PLUS_IN_MIME.is_match(header_block)
}

/// `body.slice(0, 300)` in UTF-16 units.
fn slice_300(body: &str) -> &str {
	let mut units = 0;
	for (index, c) in body.char_indices() {
		units += c.len_utf16();
		if units > 300 {
			return &body[..index];
		}
	}
	body
}

/// The POST itself, to `url` (the tools inject endpoint).
async fn post_raw_mime(http: &reqwest::Client, url: &str, raw_message: &str) {
	let result = http
		.post(url)
		.header("Content-Type", "application/json")
		.header("User-Agent", SERVICE_USER_AGENT)
		.body(serde_json::json!({ "rawMime": raw_message }).to_string())
		.timeout(INJECT_TIMEOUT)
		.send()
		.await;
	match result {
		Ok(response) if !response.status().is_success() => {
			let status = response.status().as_u16();
			let body = response.text().await.unwrap_or_default();
			tracing::warn!(
				"[INBOX] Deliverability tester inject failed: {status} {}",
				slice_300(&body)
			);
		}
		Ok(_) => {}
		Err(error) => {
			tracing::warn!("[INBOX] Deliverability tester inject skipped: {error}");
		}
	}
}

/// `forwardToDeliverabilityTester`: never fails; problems are logged.
pub async fn forward_to_deliverability_tester(state: &AppState, raw_message: &str) {
	post_raw_mime(
		&state.http,
		&state.config.deliverability_inject_url(),
		raw_message,
	)
	.await;
}

/// `maybeForwardToDeliverabilityTester`.
pub async fn maybe_forward_to_deliverability_tester(
	state: &AppState,
	raw_message: &str,
	recipients: &[String],
) {
	if should_forward_to_deliverability_tester(raw_message, recipients) {
		forward_to_deliverability_tester(state, raw_message).await;
	}
}

#[cfg(test)]
mod tests {
	use std::sync::{Arc, Mutex};

	use tokio::{
		io::{AsyncReadExt, AsyncWriteExt},
		net::TcpListener,
	};

	use super::*;

	// ─── isDeliverabilityTesterRecipient ─────────────────────────────

	#[test]
	fn matches_plus_tagged_tester_aliases_on_a_real_mailbox() {
		assert!(is_deliverability_tester_recipient(
			"pluto+test-9862962d@mail-test.reloop.email"
		));
	}

	#[test]
	fn matches_a_dedicated_tester_local_part() {
		assert!(is_deliverability_tester_recipient(
			"test-9862962d@mail-test.reloop.email"
		));
	}

	#[test]
	fn ignores_ordinary_plus_aliases_and_unrelated_addresses() {
		assert!(!is_deliverability_tester_recipient(
			"pluto+newsletter@mail-test.reloop.email"
		));
		assert!(!is_deliverability_tester_recipient(
			"pluto@mail-test.reloop.email"
		));
		assert!(!is_deliverability_tester_recipient(
			"send@support.reloop.sh"
		));
	}

	// ─── maybeForwardToDeliverabilityTester ──────────────────────────

	/// A one-shot HTTP server standing in for the mocked `fetch`: records
	/// each request (head and body) and answers 200 `{}`.
	async fn recorder() -> (String, Arc<Mutex<Vec<(String, String)>>>) {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let url = format!(
			"http://{}/api/tools/v1/deliverability-test/inject",
			listener.local_addr().unwrap()
		);
		let seen = Arc::new(Mutex::new(Vec::new()));
		let record = seen.clone();
		tokio::spawn(async move {
			while let Ok((mut socket, _)) = listener.accept().await {
				let mut buffer = Vec::new();
				let mut chunk = [0u8; 4096];
				let (head, body) = loop {
					let n = socket.read(&mut chunk).await.unwrap_or(0);
					if n == 0 {
						break (String::new(), String::new());
					}
					buffer.extend_from_slice(&chunk[..n]);
					let text = String::from_utf8_lossy(&buffer).to_string();
					if let Some(end) = text.find("\r\n\r\n") {
						let head = text[..end].to_string();
						let length: usize = head
							.lines()
							.find_map(|l| {
								l.to_ascii_lowercase()
									.strip_prefix("content-length:")
									.map(|v| v.trim().parse().unwrap_or(0))
							})
							.unwrap_or(0);
						if text.len() >= end + 4 + length {
							break (head, text[end + 4..end + 4 + length].to_string());
						}
					}
				};
				record.lock().unwrap().push((head, body));
				let _ = socket
					.write_all(
						b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
					)
					.await;
			}
		});
		(url, seen)
	}

	async fn maybe_forward(url: &str, raw: &str, recipients: &[&str]) {
		let recipients: Vec<String> = recipients.iter().map(|r| r.to_string()).collect();
		if should_forward_to_deliverability_tester(raw, &recipients) {
			post_raw_mime(&reqwest::Client::new(), url, raw).await;
		}
	}

	#[tokio::test]
	async fn posts_raw_mime_to_the_tools_inject_endpoint_for_tester_recipients() {
		let (url, seen) = recorder().await;
		let raw_mime = "From: send@support.reloop.sh\nTo: pluto+test-9862962d@mail-test.reloop.email\nSubject: Email six\n\nEmail six";
		maybe_forward(
			&url,
			raw_mime,
			&["pluto+test-9862962d@mail-test.reloop.email"],
		)
		.await;

		let seen = seen.lock().unwrap();
		assert_eq!(seen.len(), 1);
		let (head, body) = &seen[0];
		assert!(head.starts_with("POST /api/tools/v1/deliverability-test/inject "));
		assert!(
			head.to_ascii_lowercase()
				.contains("user-agent: reloopinbox/1.0")
		);
		let body: serde_json::Value = serde_json::from_str(body).unwrap();
		assert_eq!(body["rawMime"], raw_mime);
	}

	#[tokio::test]
	async fn does_not_call_tools_for_ordinary_inbound_mail() {
		let (url, seen) = recorder().await;
		maybe_forward(
			&url,
			"From: a@b.com\nTo: pluto@mail-test.reloop.email\n\nHi",
			&["pluto@mail-test.reloop.email"],
		)
		.await;
		assert!(seen.lock().unwrap().is_empty());
	}

	#[tokio::test]
	async fn still_forwards_when_to_was_rewritten_but_the_plus_tag_is_in_the_mime() {
		let (url, seen) = recorder().await;
		let raw_mime = "From: send@support.reloop.sh\nTo: pluto@mail-test.reloop.email\nX-Original-To: pluto+test-9862962d@mail-test.reloop.email\nSubject: Email six\n\nEmail six";
		maybe_forward(&url, raw_mime, &["pluto@mail-test.reloop.email"]).await;
		assert_eq!(seen.lock().unwrap().len(), 1);
	}

	// ─── forwardToDeliverabilityTester ───────────────────────────────

	#[tokio::test]
	async fn does_not_throw_when_tools_is_unreachable() {
		// Bind and drop a listener: nothing accepts on that port.
		let port = TcpListener::bind("127.0.0.1:0")
			.await
			.unwrap()
			.local_addr()
			.unwrap()
			.port();
		post_raw_mime(
			&reqwest::Client::new(),
			&format!("http://127.0.0.1:{port}/api/tools/v1/deliverability-test/inject"),
			"From: a@b.com\nTo: b@c.com\n\nHi",
		)
		.await;
	}
}
