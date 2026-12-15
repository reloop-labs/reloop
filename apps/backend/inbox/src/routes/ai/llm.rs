//! OpenRouter chat completions, replacing the AI SDK's `generateText` /
//! `streamText` with `createOpenRouter({ apiKey })` (copied from
//! `template/src/ai/llm.rs`, OpenRouter only).
//!
//! As the AI SDK did: the prompt is one user message, `max_tokens: 2048`,
//! and a request that fails with a network error or a 408/409/429/5xx is
//! retried twice (2 s then 4 s, or the provider's `retry-after(-ms)` when
//! under a minute). A stream that fails after it started just ends:
//! `toTextStreamResponse` only forwarded text deltas.
//!
//! Bounds the AI SDK did not have (template's): connect, first-byte, idle
//! and total deadlines and size caps. An upstream error body is never read,
//! logged or returned; only its status is logged.

use std::{
	collections::VecDeque,
	pin::Pin,
	sync::LazyLock,
	time::{Duration, Instant},
};

use futures_util::{Stream, stream};
use reqwest::header::HeaderMap;
use serde_json::{Value, json};

/// `createOpenRouter`'s default `baseURL`.
pub const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
/// `maxOutputTokens: 2048`.
pub const MAX_OUTPUT_TOKENS: u32 = 2048;
/// The AI SDK's `maxRetries` default.
pub const MAX_RETRIES: u32 = 2;
/// The AI SDK's `initialDelayInMs`; doubled after every retry.
pub const INITIAL_RETRY_DELAY: Duration = Duration::from_secs(2);

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Until the response headers arrive.
pub const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(45);
/// Longest silence between two chunks of a stream.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// A whole generation, start to end.
pub const TOTAL_TIMEOUT: Duration = Duration::from_secs(240);
/// Bytes read from one upstream response.
pub const MAX_UPSTREAM_BYTES: usize = 8 * 1024 * 1024;
/// One SSE line.
pub const MAX_LINE_BYTES: usize = 256 * 1024;
/// Text produced by one generation; past this the output is cut.
pub const MAX_TEXT_BYTES: usize = 512 * 1024;

/// A generation failed. Carries no detail: what went wrong is logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failed;

/// Text deltas in order. A failure ends the stream.
pub type TextStream = Pin<Box<dyn Stream<Item = String> + Send>>;

/// The client for provider calls: no redirects (the `Authorization` header
/// must not follow one), certificates always verified, no overall timeout
/// (streams are bounded by the deadlines above).
static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
	reqwest::Client::builder()
		.user_agent(reloop_service::http::USER_AGENT)
		.connect_timeout(CONNECT_TIMEOUT)
		.redirect(reqwest::redirect::Policy::none())
		.pool_idle_timeout(Duration::from_secs(30))
		.build()
		.unwrap_or_default()
});

/// One OpenRouter call.
#[derive(Debug, Clone)]
pub struct Request {
	pub api_key: String,
	pub model: String,
	pub prompt: String,
}

fn body(req: &Request, stream: bool) -> Value {
	json!({
		"model": req.model,
		"max_tokens": MAX_OUTPUT_TOKENS,
		"messages": [{"role": "user", "content": req.prompt}],
		"stream": stream,
	})
}

/// `APICallError.isRetryable`.
fn retryable_status(status: u16) -> bool {
	matches!(status, 408 | 409 | 429) || status >= 500
}

/// `getRetryDelayInMs`: the provider's `retry-after-ms` / `retry-after`
/// (seconds) when it is under a minute (or under the backoff), else the
/// backoff.
pub fn retry_delay(headers: Option<&HeaderMap>, backoff: Duration) -> Duration {
	let header = |name: &str| {
		headers
			.and_then(|h| h.get(name))
			.and_then(|v| v.to_str().ok())
			.and_then(|v| v.trim().parse::<f64>().ok())
	};
	let ms = header("retry-after-ms").or_else(|| header("retry-after").map(|s| s * 1000.0));
	match ms {
		Some(ms) if ms >= 0.0 && (ms < 60_000.0 || ms < backoff.as_millis() as f64) => {
			Duration::from_millis(ms as u64)
		}
		_ => backoff,
	}
}

enum Attempt {
	Ok(reqwest::Response),
	Retry(Option<HeaderMap>),
	Fail,
}

async fn attempt(req: &Request, stream: bool) -> Attempt {
	let mut request = CLIENT
		.post(format!("{OPENROUTER_BASE_URL}/chat/completions"))
		.bearer_auth(&req.api_key)
		.json(&body(req, stream));
	if stream {
		request = request.header("accept", "text/event-stream");
	}
	match tokio::time::timeout(FIRST_BYTE_TIMEOUT, request.send()).await {
		Ok(Ok(response)) => {
			let status = response.status();
			if status.is_success() {
				return Attempt::Ok(response);
			}
			// The body is dropped unread: it can echo the prompt or the key.
			tracing::warn!(
				model = req.model,
				status = status.as_u16(),
				"[AI] OpenRouter refused the request"
			);
			if retryable_status(status.as_u16()) {
				Attempt::Retry(Some(response.headers().clone()))
			} else {
				Attempt::Fail
			}
		}
		Ok(Err(error)) => {
			tracing::warn!(model = req.model, error = %error.without_url(), "[AI] OpenRouter request failed");
			Attempt::Retry(None)
		}
		Err(_) => {
			tracing::warn!(model = req.model, "[AI] OpenRouter did not answer in time");
			Attempt::Retry(None)
		}
	}
}

/// Sends the request (with the AI SDK's retries) and waits for a 2xx.
async fn send(req: &Request, stream: bool) -> Result<reqwest::Response, Failed> {
	let mut backoff = INITIAL_RETRY_DELAY;
	let mut tries = 0;
	loop {
		tries += 1;
		match attempt(req, stream).await {
			Attempt::Ok(response) => return Ok(response),
			Attempt::Fail => return Err(Failed),
			Attempt::Retry(headers) => {
				if tries > MAX_RETRIES {
					return Err(Failed);
				}
				tokio::time::sleep(retry_delay(headers.as_ref(), backoff)).await;
				backoff *= 2;
			}
		}
	}
}

/// `generateText({ model, prompt, maxOutputTokens: 2048 })`: the text.
pub async fn generate_text(req: &Request) -> Result<String, Failed> {
	let response = send(req, false).await?;
	if response
		.content_length()
		.is_some_and(|n| n > MAX_UPSTREAM_BYTES as u64)
	{
		tracing::warn!("[AI] OpenRouter response too large");
		return Err(Failed);
	}
	let bytes = match tokio::time::timeout(TOTAL_TIMEOUT, response.bytes()).await {
		Ok(Ok(bytes)) if bytes.len() <= MAX_UPSTREAM_BYTES => bytes,
		_ => {
			tracing::warn!("[AI] OpenRouter response unreadable");
			return Err(Failed);
		}
	};
	completion_text(&bytes)
}

/// The text of a non-streamed completion; `Err` for an error body or one
/// without choices (the provider's response schema refused those).
fn completion_text(bytes: &[u8]) -> Result<String, Failed> {
	let value: Value = serde_json::from_slice(bytes).map_err(|_| Failed)?;
	if value.get("error").is_some_and(|e| !e.is_null()) {
		tracing::warn!("[AI] OpenRouter returned an error");
		return Err(Failed);
	}
	let choice = value.pointer("/choices/0").ok_or(Failed)?;
	Ok(choice
		.pointer("/message/content")
		.and_then(Value::as_str)
		.unwrap_or_default()
		.to_string())
}

/// `streamText(...).textStream`. The request starts when the stream is
/// first polled, so the response headers go out at once, as in TS.
pub fn stream_text(req: Request) -> TextStream {
	let state = Reader {
		request: Some(req),
		response: None,
		deadline: Instant::now() + TOTAL_TIMEOUT,
		buf: Vec::new(),
		read: 0,
		produced: 0,
		pending: VecDeque::new(),
		done: false,
	};
	Box::pin(stream::unfold(state, |mut reader| async move {
		let item = reader.next().await?;
		Some((item, reader))
	}))
}

enum Line {
	Skip,
	Text(String),
	Done,
	Failed,
}

fn parse_line(line: &[u8]) -> Line {
	let line = line.strip_suffix(b"\r").unwrap_or(line);
	let Some(data) = line.strip_prefix(b"data:") else {
		// Comments (`: OPENROUTER PROCESSING`), `event:`, blank lines.
		return Line::Skip;
	};
	let data = data.trim_ascii();
	if data == b"[DONE]" {
		return Line::Done;
	}
	let Ok(value) = serde_json::from_slice::<Value>(data) else {
		return Line::Skip;
	};
	if value.get("error").is_some_and(|e| !e.is_null()) {
		return Line::Failed;
	}
	match value
		.pointer("/choices/0/delta/content")
		.and_then(Value::as_str)
	{
		Some(text) if !text.is_empty() => Line::Text(text.to_string()),
		_ => Line::Skip,
	}
}

struct Reader {
	request: Option<Request>,
	response: Option<reqwest::Response>,
	deadline: Instant,
	buf: Vec<u8>,
	read: usize,
	produced: usize,
	pending: VecDeque<String>,
	done: bool,
}

impl Reader {
	/// Moves complete lines from `buf` into `pending`.
	fn drain_lines(&mut self) -> Result<(), Failed> {
		let mut start = 0;
		let result = loop {
			let Some(len) = self.buf[start..].iter().position(|&b| b == b'\n') else {
				break Ok(());
			};
			let line = parse_line(&self.buf[start..start + len]);
			start += len + 1;
			match line {
				Line::Skip => {}
				Line::Text(text) => {
					self.produced += text.len();
					if self.produced > MAX_TEXT_BYTES {
						tracing::warn!("[AI] Output cut at the size cap");
						self.done = true;
						break Ok(());
					}
					self.pending.push_back(text);
				}
				Line::Done => {
					self.done = true;
					break Ok(());
				}
				Line::Failed => {
					tracing::warn!("[AI] OpenRouter reported an error mid-stream");
					break Err(Failed);
				}
			}
		};
		self.buf.drain(..start);
		result?;
		if self.buf.len() > MAX_LINE_BYTES {
			tracing::warn!("[AI] OpenRouter sent an oversized line");
			return Err(Failed);
		}
		Ok(())
	}

	async fn next(&mut self) -> Option<String> {
		if let Some(request) = self.request.take() {
			match send(&request, true).await {
				Ok(response) => {
					if response
						.content_length()
						.is_some_and(|n| n > MAX_UPSTREAM_BYTES as u64)
					{
						tracing::warn!("[AI] OpenRouter response too large");
						return self.fail();
					}
					self.response = Some(response);
				}
				Err(Failed) => return self.fail(),
			}
		}
		loop {
			if let Some(text) = self.pending.pop_front() {
				return Some(text);
			}
			if self.done {
				// Dropping the response closes the upstream connection.
				self.response = None;
				return None;
			}
			let response = self.response.as_mut()?;
			let Some(left) = self.deadline.checked_duration_since(Instant::now()) else {
				tracing::warn!("[AI] Generation hit the total deadline");
				return self.fail();
			};
			let chunk = match tokio::time::timeout(left.min(IDLE_TIMEOUT), response.chunk()).await {
				Ok(Ok(Some(chunk))) => chunk,
				Ok(Ok(None)) => {
					// Upstream ended without `[DONE]`: whatever is left is the last line.
					let rest = std::mem::take(&mut self.buf);
					if let Line::Text(text) = parse_line(&rest) {
						self.pending.push_back(text);
					}
					self.done = true;
					continue;
				}
				Ok(Err(error)) => {
					tracing::warn!(error = %error.without_url(), "[AI] OpenRouter stream broke");
					return self.fail();
				}
				Err(_) => {
					tracing::warn!("[AI] OpenRouter stream stalled");
					return self.fail();
				}
			};
			self.read += chunk.len();
			if self.read > MAX_UPSTREAM_BYTES {
				tracing::warn!("[AI] OpenRouter response too large");
				return self.fail();
			}
			self.buf.extend_from_slice(&chunk);
			if self.drain_lines().is_err() {
				return self.fail();
			}
		}
	}

	/// Ends the stream; text already queued is dropped, as the AI SDK's
	/// text stream stopped at the error part.
	fn fail(&mut self) -> Option<String> {
		self.response = None;
		self.pending.clear();
		self.done = true;
		None
	}
}

#[cfg(test)]
mod tests {
	use reqwest::header::HeaderValue;

	use super::*;

	#[test]
	fn parses_openai_sse_lines() {
		assert!(matches!(
			parse_line(br#"data: {"choices":[{"delta":{"content":"Hi"}}]}"#),
			Line::Text(t) if t == "Hi"
		));
		assert!(matches!(parse_line(b"data: [DONE]\r"), Line::Done));
		assert!(matches!(parse_line(b": OPENROUTER PROCESSING"), Line::Skip));
		assert!(matches!(
			parse_line(br#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#),
			Line::Skip
		));
		assert!(matches!(
			parse_line(br#"data: {"error":{"message":"bad key"}}"#),
			Line::Failed
		));
	}

	#[test]
	fn request_body_is_one_user_message() {
		let req = Request {
			api_key: "k".into(),
			model: "openai/gpt-4o-mini".into(),
			prompt: "Write".into(),
		};
		let b = body(&req, true);
		assert_eq!(b["max_tokens"], 2048);
		assert_eq!(b["stream"], true);
		assert_eq!(b["messages"], json!([{"role": "user", "content": "Write"}]));
	}

	#[test]
	fn completion_text_reads_the_first_choice() {
		assert_eq!(
			completion_text(br#"{"choices":[{"message":{"content":" Hi "}}]}"#).unwrap(),
			" Hi "
		);
		assert_eq!(
			completion_text(br#"{"choices":[{"message":{"content":null}}]}"#).unwrap(),
			""
		);
		assert!(completion_text(br#"{"error":{"message":"x"}}"#).is_err());
		assert!(completion_text(br#"{"choices":[]}"#).is_err());
		assert!(completion_text(b"nope").is_err());
	}

	#[test]
	fn retries_follow_the_ai_sdk() {
		for status in [408, 409, 429, 500, 503] {
			assert!(retryable_status(status), "{status}");
		}
		for status in [400, 401, 403, 404, 422] {
			assert!(!retryable_status(status), "{status}");
		}
		let backoff = Duration::from_secs(2);
		assert_eq!(retry_delay(None, backoff), backoff);
		let mut headers = HeaderMap::new();
		headers.insert("retry-after", HeaderValue::from_static("3"));
		assert_eq!(retry_delay(Some(&headers), backoff), Duration::from_secs(3));
		headers.insert("retry-after-ms", HeaderValue::from_static("150"));
		assert_eq!(
			retry_delay(Some(&headers), backoff),
			Duration::from_millis(150)
		);
		let mut far = HeaderMap::new();
		far.insert("retry-after", HeaderValue::from_static("120"));
		assert_eq!(retry_delay(Some(&far), backoff), backoff);
	}
}
