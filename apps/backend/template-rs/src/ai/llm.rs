//! One streaming client for every provider: OpenRouter, OpenAI, Gemini (its
//! OpenAI-compatible endpoint) and Ollama (`/v1/chat/completions`) all speak
//! OpenAI chat-completions streaming. This replaces the AI SDK and the
//! hand-written Ollama NDJSON reader.
//!
//! Bounds on every call: connect, first-byte, idle and total deadlines; a cap
//! on the bytes read from upstream, on one SSE line and on the text produced.
//! An upstream error body is never read, logged or returned (it can echo
//! keys or prompts); only its status is logged.

use std::{
	pin::Pin,
	time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{Stream, stream};
use serde_json::{Value, json};

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Until the response headers arrive.
pub const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(45);
/// Longest silence between two chunks of a stream.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// A whole generation, start to end.
pub const TOTAL_TIMEOUT: Duration = Duration::from_secs(240);
/// Bytes read from one upstream response.
pub const MAX_UPSTREAM_BYTES: usize = 8 * 1024 * 1024;
/// One SSE line (a single delta is a few bytes; this is generous).
pub const MAX_LINE_BYTES: usize = 256 * 1024;
/// Text produced by one generation. 8,000 tokens is roughly 32 KB of HTML;
/// past this the output is cut.
pub const MAX_TEXT_BYTES: usize = 512 * 1024;

/// A generation failed after it started (or could not start). Deliberately
/// carries no detail: what went wrong is logged, never shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamFailed;

/// Text deltas in order; an `Err` is the last item.
pub type TextStream = Pin<Box<dyn Stream<Item = Result<String, StreamFailed>> + Send>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
	OpenRouter,
	OpenAi,
	Gemini,
	Ollama,
}

impl Provider {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::OpenRouter => "openrouter",
			Self::OpenAi => "openai",
			Self::Gemini => "gemini",
			Self::Ollama => "ollama",
		}
	}
}

/// A reference image, already fetched and checked.
#[derive(Debug, Clone)]
pub struct ImagePart {
	pub bytes: Vec<u8>,
	pub media_type: &'static str,
}

/// One chat-completions call.
pub struct ChatRequest<'a> {
	pub provider: Provider,
	/// `<base>/chat/completions` is called.
	pub base_url: &'a str,
	pub api_key: Option<&'a str>,
	pub model: &'a str,
	pub system: &'a str,
	pub prompt: &'a str,
	pub images: &'a [ImagePart],
	pub max_output_tokens: u32,
	/// `HTTP-Referer` for OpenRouter's app attribution.
	pub referer: Option<&'a str>,
}

/// The client used for provider calls: no redirects (an `Authorization`
/// header must not follow one), certificates always verified.
pub fn client() -> reqwest::Result<reqwest::Client> {
	reqwest::Client::builder()
		.user_agent(reloop_service::http::USER_AGENT)
		.connect_timeout(CONNECT_TIMEOUT)
		.redirect(reqwest::redirect::Policy::none())
		.pool_idle_timeout(Duration::from_secs(30))
		.build()
}

fn body(req: &ChatRequest<'_>) -> Value {
	let user: Value = if req.images.is_empty() {
		Value::String(req.prompt.to_string())
	} else {
		let mut parts = vec![json!({"type": "text", "text": req.prompt})];
		parts.extend(req.images.iter().map(|image| {
			json!({
				"type": "image_url",
				"image_url": {
					"url": format!("data:{};base64,{}", image.media_type, STANDARD.encode(&image.bytes)),
				},
			})
		}));
		Value::Array(parts)
	};
	let mut body = json!({
		"model": req.model,
		"stream": true,
		"messages": [
			{"role": "system", "content": req.system},
			{"role": "user", "content": user},
		],
	});
	let limit = match req.provider {
		// `max_tokens` is deprecated (and refused by reasoning models) there.
		Provider::OpenAi => "max_completion_tokens",
		_ => "max_tokens",
	};
	body[limit] = json!(req.max_output_tokens);
	if req.provider == Provider::Ollama {
		// The TS Ollama call's `temperature: 0.4`.
		body["temperature"] = json!(0.4);
	}
	body
}

/// Sends the request and waits for a 2xx with headers. `Err` (already
/// logged) on connect failure, timeout or a non-2xx status.
pub async fn open(
	http: &reqwest::Client,
	req: &ChatRequest<'_>,
) -> Result<TextStream, StreamFailed> {
	let started = Instant::now();
	let mut request = http
		.post(format!("{}/chat/completions", req.base_url))
		.header("accept", "text/event-stream")
		.json(&body(req));
	if let Some(key) = req.api_key.filter(|k| !k.is_empty()) {
		request = request.bearer_auth(key);
	}
	if req.provider == Provider::OpenRouter {
		if let Some(referer) = req.referer {
			request = request.header("HTTP-Referer", referer);
		}
		request = request.header("X-Title", "Reloop Template Engine");
	}
	let provider = req.provider.as_str();
	let response = match tokio::time::timeout(FIRST_BYTE_TIMEOUT, request.send()).await {
		Ok(Ok(response)) => response,
		Ok(Err(error)) => {
			// reqwest errors name the URL, never the key or body.
			tracing::warn!(provider, model = req.model, error = %error.without_url(), "AI provider request failed");
			return Err(StreamFailed);
		}
		Err(_) => {
			tracing::warn!(
				provider,
				model = req.model,
				"AI provider did not answer in time"
			);
			return Err(StreamFailed);
		}
	};
	let status = response.status();
	if !status.is_success() {
		// The body is dropped unread: it can echo the prompt or the key.
		tracing::warn!(
			provider,
			model = req.model,
			status = status.as_u16(),
			"AI provider refused the request"
		);
		return Err(StreamFailed);
	}
	if response
		.content_length()
		.is_some_and(|n| n > MAX_UPSTREAM_BYTES as u64)
	{
		tracing::warn!(provider, "AI provider response too large");
		return Err(StreamFailed);
	}
	Ok(text_stream(response, provider, started + TOTAL_TIMEOUT))
}

struct Reader {
	response: Option<reqwest::Response>,
	provider: &'static str,
	deadline: Instant,
	buf: Vec<u8>,
	read: usize,
	produced: usize,
	pending: std::collections::VecDeque<String>,
	done: bool,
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

impl Reader {
	/// Moves complete lines from `buf` into `pending`.
	fn drain_lines(&mut self) -> Result<(), StreamFailed> {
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
						tracing::warn!(provider = self.provider, "AI output cut at the size cap");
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
					tracing::warn!(
						provider = self.provider,
						"AI provider reported an error mid-stream"
					);
					break Err(StreamFailed);
				}
			}
		};
		self.buf.drain(..start);
		result?;
		if self.buf.len() > MAX_LINE_BYTES {
			tracing::warn!(
				provider = self.provider,
				"AI provider sent an oversized line"
			);
			return Err(StreamFailed);
		}
		Ok(())
	}

	async fn next(&mut self) -> Option<Result<String, StreamFailed>> {
		loop {
			if let Some(text) = self.pending.pop_front() {
				return Some(Ok(text));
			}
			if self.done {
				// Dropping the response closes the upstream connection.
				self.response = None;
				return None;
			}
			let response = self.response.as_mut()?;
			let now = Instant::now();
			let Some(left) = self.deadline.checked_duration_since(now) else {
				tracing::warn!(
					provider = self.provider,
					"AI generation hit the total deadline"
				);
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
					tracing::warn!(provider = self.provider, error = %error.without_url(), "AI stream broke");
					return self.fail();
				}
				Err(_) => {
					tracing::warn!(provider = self.provider, "AI stream stalled");
					return self.fail();
				}
			};
			self.read += chunk.len();
			if self.read > MAX_UPSTREAM_BYTES {
				tracing::warn!(provider = self.provider, "AI provider response too large");
				return self.fail();
			}
			self.buf.extend_from_slice(&chunk);
			if self.drain_lines().is_err() {
				return self.fail();
			}
		}
	}

	fn fail(&mut self) -> Option<Result<String, StreamFailed>> {
		self.response = None;
		self.pending.clear();
		self.done = true;
		// Text already queued is dropped; the caller sees the failure next.
		Some(Err(StreamFailed))
	}
}

fn text_stream(
	response: reqwest::Response,
	provider: &'static str,
	deadline: Instant,
) -> TextStream {
	let reader = Reader {
		response: Some(response),
		provider,
		deadline,
		buf: Vec::new(),
		read: 0,
		produced: 0,
		pending: Default::default(),
		done: false,
	};
	Box::pin(stream::unfold(reader, |mut reader| async move {
		let item = reader.next().await?;
		Some((item, reader))
	}))
}

/// A stream of the given chunks, one every `delay` (the TS mock fallback).
pub fn from_chunks(chunks: Vec<String>, delay: Duration) -> TextStream {
	Box::pin(stream::unfold(
		(chunks.into_iter(), false),
		move |(mut chunks, started)| async move {
			let chunk = chunks.next()?;
			if started {
				tokio::time::sleep(delay).await;
			}
			Some((Ok(chunk), (chunks, true)))
		},
	))
}

/// A stream that fails at once.
pub fn failed() -> TextStream {
	Box::pin(stream::iter([Err(StreamFailed)]))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_openai_sse_lines() {
		assert!(matches!(
			parse_line(br#"data: {"choices":[{"delta":{"content":"<p>"}}]}"#),
			Line::Text(t) if t == "<p>"
		));
		assert!(matches!(parse_line(b"data: [DONE]\r"), Line::Done));
		assert!(matches!(parse_line(b": OPENROUTER PROCESSING"), Line::Skip));
		assert!(matches!(
			parse_line(br#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#),
			Line::Skip
		));
		assert!(matches!(
			parse_line(br#"data: {"error":{"message":"key sk-123 invalid"}}"#),
			Line::Failed
		));
		assert!(matches!(parse_line(b"data: {not json"), Line::Skip));
	}

	#[test]
	fn request_body_per_provider() {
		let images = [ImagePart {
			bytes: vec![1, 2, 3],
			media_type: "image/png",
		}];
		let mut req = ChatRequest {
			provider: Provider::OpenAi,
			base_url: "http://x",
			api_key: None,
			model: "gpt-4o-mini",
			system: "sys",
			prompt: "hi",
			images: &images,
			max_output_tokens: 8000,
			referer: None,
		};
		let b = body(&req);
		assert_eq!(b["max_completion_tokens"], 8000);
		assert_eq!(b["messages"][0]["content"], "sys");
		assert_eq!(
			b["messages"][1]["content"][1]["image_url"]["url"],
			"data:image/png;base64,AQID"
		);
		req.provider = Provider::Ollama;
		req.images = &[];
		let b = body(&req);
		assert_eq!(b["max_tokens"], 8000);
		assert_eq!(b["temperature"], 0.4);
		assert_eq!(b["messages"][1]["content"], "hi");
	}
}
