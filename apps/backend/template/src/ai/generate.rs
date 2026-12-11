//! `createAIStream`: picks a provider and model and opens the text stream.
//!
//! Ladder (as TS): with reference images, the vision path (Gemini, then
//! OpenAI); then OpenRouter → Gemma/Ollama → Gemini → OpenAI → OpenRouter's
//! default model → Ollama's default model → a static mock template.
//!
//! Failure semantics follow what TS did in practice: the AI SDK providers
//! (OpenRouter, Gemini, OpenAI) never fell through; a failed call produced
//! an empty or cut stream (here: a stream ending in `Err`). Ollama was
//! checked before use and fell through to the next rung on failure.

use std::{sync::LazyLock, time::Duration};

use regex::Regex;

use super::{
	Ai,
	guard::AI_LIMITS,
	images,
	llm::{self, ChatRequest, Provider, TextStream},
};

/// Default system prompt tuned for TipTap / React Email editor HTML.
pub const DEFAULT_TEMPLATE_AI_SYSTEM: &str = "You are an expert email designer for Reloop's React Email editor (TipTap).

Generate a complete, production-ready HTML email body that the editor can load with setContent.

Rules:
- Output ONLY raw HTML — no markdown fences, no commentary.
- Prefer table-based layout with inline CSS (email-client safe).
- Use semantic tags TipTap understands well: p, h1, h2, h3, strong, em, a, ul, ol, li, img, hr, blockquote.
- Include a clear visual hierarchy, readable copy, and one primary CTA button (styled <a>).
- Keep width ~560–600px, mobile-friendly.
- Use {{variable_name}} placeholders where personalization helps (e.g. {{first_name}}).
- Do not wrap the document in explanations — start with <!DOCTYPE html> or a root <table>/<div>.";

const VISION_SYSTEM_SUFFIX: &str = "

You may receive reference image(s). Match their layout, spacing, typography hierarchy, color palette, and overall tone when generating the email HTML. Use email-safe inline styles that approximate the design; do not invent external image URLs unless the user provided them.";

/// How the stream was produced. The TS route answered the `ui-message-*`
/// and text modes differently for AI SDK streams and for the raw
/// Ollama/mock byte streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
	/// OpenRouter, Gemini, OpenAI (the AI SDK's `streamText`).
	Sdk,
	/// Ollama or the mock.
	Raw,
}

pub struct AiStream {
	pub kind: StreamKind,
	pub text: TextStream,
}

pub struct AiStreamInput<'a> {
	pub prompt: &'a str,
	pub system: &'a str,
	pub model: Option<&'a str>,
	/// The caller's own Gemini/OpenAI key (`/v1/ai` `apiKey`).
	pub api_key: Option<&'a str>,
	/// Reference image URLs (agent attachments).
	pub images: &'a [String],
}

/// `getVisionCapability`: whether the server has credentials for a vision
/// model (provider, model).
pub fn vision_capability(ai: &Ai) -> Option<(&'static str, &str)> {
	if ai.config.gemini_api_key.is_some() {
		Some(("gemini", ai.config.vision_model.as_str()))
	} else if ai.config.openai_api_key.is_some() {
		Some(("openai", ai.config.openai_vision_model.as_str()))
	} else {
		None
	}
}

pub const NO_VISION_REASON: &str = "No vision model configured. Set GEMINI_API_KEY (or GOOGLE_GENERATIVE_AI_API_KEY) or OPENAI_API_KEY to analyze reference images.";

fn is_gemma(ai: &Ai, model: &str) -> bool {
	let m = model.to_lowercase();
	m.contains("gemma") || m.starts_with("ollama:") || m == ai.config.gemma_model.to_lowercase()
}

fn is_gemini(model: &str) -> bool {
	model.to_lowercase().contains("gemini")
}

/// OpenRouter ids look like `provider/model:variant`.
fn is_openrouter(ai: &Ai, model: &str) -> bool {
	let m = model.to_lowercase();
	m.starts_with("openrouter:")
		|| m.contains('/')
		|| m == ai.config.openrouter_model.to_lowercase()
}

impl Ai {
	async fn sdk(
		&self,
		provider: Provider,
		api_key: Option<&str>,
		model: &str,
		system: &str,
		prompt: &str,
		images: &[llm::ImagePart],
	) -> AiStream {
		let (base_url, referer) = match provider {
			Provider::OpenRouter => (
				self.config.openrouter_base_url.as_str(),
				Some(self.config.base_url.as_str()),
			),
			Provider::Gemini => (self.config.gemini_base_url.as_str(), None),
			Provider::OpenAi | Provider::Ollama => (self.config.openai_base_url.as_str(), None),
		};
		let request = ChatRequest {
			provider,
			base_url,
			api_key,
			model,
			system,
			prompt,
			images,
			max_output_tokens: AI_LIMITS.max_output_tokens,
			referer,
		};
		let text = llm::open(&self.http, &request)
			.await
			.unwrap_or_else(|_| llm::failed());
		AiStream {
			kind: StreamKind::Sdk,
			text,
		}
	}

	/// `streamGemmaOllama`: `None` when Ollama is unreachable or refuses.
	async fn ollama(&self, model: &str, system: &str, prompt: &str) -> Option<AiStream> {
		let name = match model.strip_prefix("ollama:") {
			Some(name) => name,
			None if model.is_empty() => self.config.gemma_model.as_str(),
			None => model,
		};
		let base_url = format!("{}/v1", self.config.ollama_base_url);
		let request = ChatRequest {
			provider: Provider::Ollama,
			base_url: &base_url,
			api_key: None,
			model: name,
			system,
			prompt,
			images: &[],
			max_output_tokens: AI_LIMITS.max_output_tokens,
			referer: None,
		};
		let text = llm::open(&self.http, &request).await.ok()?;
		Some(AiStream {
			kind: StreamKind::Raw,
			text,
		})
	}

	/// Opens a generation; never fails (the last rung is the mock).
	pub async fn create_ai_stream(&self, input: AiStreamInput<'_>) -> AiStream {
		let config = &self.config;
		let openrouter = config.openrouter_enabled();
		let default_model = if openrouter {
			&config.openrouter_model
		} else {
			&config.gemma_model
		};
		let resolved = input
			.model
			.filter(|m| !m.is_empty())
			.unwrap_or(default_model);
		let has_images = !input.images.is_empty();
		let system = if has_images {
			format!("{}{VISION_SYSTEM_SUFFIX}", input.system)
		} else {
			input.system.to_string()
		};
		let caller_key = input.api_key.filter(|k| !k.is_empty());
		let gemini_key = caller_key.or(config.gemini_api_key.as_deref());
		let openai_key = caller_key.or(config.openai_api_key.as_deref());
		let prompt = input.prompt;

		// Vision path when reference images are provided. Images are only
		// fetched when a vision provider can use them (TS fetched them
		// regardless).
		if has_images && (gemini_key.is_some() || openai_key.is_some()) {
			let parts =
				images::load_image_parts(self.images, input.images, config.vision_max_images).await;
			if !parts.is_empty() {
				if gemini_key.is_some() {
					let model = if is_gemini(resolved) && !is_gemma(self, resolved) {
						resolved
					} else {
						&config.vision_model
					};
					return self
						.sdk(Provider::Gemini, gemini_key, model, &system, prompt, &parts)
						.await;
				}
				if openai_key.is_some() {
					let model = if !is_gemma(self, resolved)
						&& !is_gemini(resolved)
						&& !is_openrouter(self, resolved)
					{
						resolved
					} else {
						&config.openai_vision_model
					};
					return self
						.sdk(Provider::OpenAi, openai_key, model, &system, prompt, &parts)
						.await;
				}
			}
			// No vision provider or no image loaded: text-only, with the
			// attachment URLs already in the prompt.
		}

		let openrouter_key = Some(config.openrouter_api_key.as_str());
		if openrouter && is_openrouter(self, resolved) {
			let model = resolved.strip_prefix("openrouter:").unwrap_or(resolved);
			return self
				.sdk(
					Provider::OpenRouter,
					openrouter_key,
					model,
					&system,
					prompt,
					&[],
				)
				.await;
		}
		if is_gemma(self, resolved)
			&& let Some(stream) = self.ollama(resolved, &system, prompt).await
		{
			return stream;
		}
		if is_gemini(resolved) && gemini_key.is_some() {
			return self
				.sdk(Provider::Gemini, gemini_key, resolved, &system, prompt, &[])
				.await;
		}
		if !is_gemma(self, resolved)
			&& !is_gemini(resolved)
			&& !is_openrouter(self, resolved)
			&& openai_key.is_some()
		{
			return self
				.sdk(Provider::OpenAi, openai_key, resolved, &system, prompt, &[])
				.await;
		}
		if openrouter {
			return self
				.sdk(
					Provider::OpenRouter,
					openrouter_key,
					&config.openrouter_model,
					&system,
					prompt,
					&[],
				)
				.await;
		}
		if let Some(stream) = self.ollama(&config.gemma_model, &system, prompt).await {
			return stream;
		}
		AiStream {
			kind: StreamKind::Raw,
			text: llm::from_chunks(mock_chunks(prompt), Duration::from_millis(12)),
		}
	}
}

// ── Mock fallback ───────────────────────────────────────────────────────

static USER_TURN: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)(?:^|\n)User:\s*\n").expect("valid regex"));
static TURN_END: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)\n(?:User|Assistant|##)(?-u:\b)").expect("valid regex"));
static FROM_HASHES: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?s)##.*").expect("valid regex"));
static FROM_CURRENT_HTML: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?is)Current HTML.*").expect("valid regex"));
static FROM_RESPOND: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?is)Respond with the complete.*").expect("valid regex"));
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?[^>]+>").expect("valid regex"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("valid regex"));

/// The last `User:` turn of an agent prompt, as the TS
/// `/(?:^|\n)User:\s*\n([\s\S]*?)(?=\n(?:User|Assistant|##)\b|$)/gi`.
fn last_user_turn(prompt: &str) -> Option<&str> {
	let mut last = None;
	let mut start = 0;
	while let Some(header) = USER_TURN.find_at(prompt, start) {
		let from = header.end();
		let to = TURN_END
			.find_at(prompt, from)
			.map_or(prompt.len(), |m| m.start());
		last = Some(&prompt[from..to]);
		start = to.max(from);
		if start >= prompt.len() {
			break;
		}
	}
	last
}

/// A short, escaped brief for the mock; never the whole prompt.
fn extract_user_brief_for_mock(prompt: &str) -> String {
	let last = last_user_turn(prompt)
		.map(str::trim)
		.filter(|s| !s.is_empty());
	let raw = last.unwrap_or(prompt).trim();
	let cleaned = FROM_HASHES.replace(raw, "");
	let cleaned = FROM_CURRENT_HTML.replace(&cleaned, "");
	let cleaned = FROM_RESPOND.replace(&cleaned, "");
	let cleaned = TAG.replace_all(&cleaned, " ");
	let cleaned = SPACES.replace_all(&cleaned, " ");
	let brief: String = cleaned.trim().chars().take(120).collect();
	let brief = if brief.is_empty() {
		"your request".to_string()
	} else {
		brief
	};
	brief
		.replace('&', "&amp;")
		.replace('<', "&lt;")
		.replace('>', "&gt;")
		.replace('"', "&quot;")
}

pub fn mock_template_html(prompt: &str) -> String {
	let safe = extract_user_brief_for_mock(prompt);
	format!(
		r#"<table role="presentation" width="100%" cellspacing="0" cellpadding="0" style="max-width:560px;margin:0 auto;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif;background-color:#ffffff;border-radius:16px;border:1px solid #e4e4e7;">
  <tr>
    <td style="padding:32px;">
      <p style="margin:0 0 8px;font-size:12px;font-weight:600;letter-spacing:0.04em;text-transform:uppercase;color:#71717a;">Preview</p>
      <h1 style="color:#09090b;font-size:24px;font-weight:700;margin:0 0 16px;line-height:1.25;">You're all set</h1>
      <p style="color:#52525b;font-size:15px;line-height:1.6;margin:0 0 16px;">Hi {{{{first_name}}}} — here's a starter template for <strong>{safe}</strong>.</p>
      <p style="color:#52525b;font-size:15px;line-height:1.6;margin:0 0 28px;">Connect a model (OpenRouter, Ollama/Gemma, Gemini, or OpenAI) for full AI generation. This is a local fallback so the editor never shows raw prompts.</p>
      <a href="https://reloop.sh" style="display:inline-block;background-color:#18181b;color:#ffffff;text-decoration:none;font-weight:600;font-size:14px;padding:12px 24px;border-radius:8px;">Get Started Now &rarr;</a>
    </td>
  </tr>
</table>"#
	)
}

/// `mockHtml.match(/.{1,80}/g)`: up to 80 UTF-16 units per chunk; `.` skips
/// line breaks, so they are dropped, exactly as TS did.
fn mock_chunks(prompt: &str) -> Vec<String> {
	let html = mock_template_html(prompt);
	let mut chunks = Vec::new();
	for line in html.split(['\n', '\r', '\u{2028}', '\u{2029}']) {
		let mut chunk = String::new();
		let mut units = 0;
		for c in line.chars() {
			if units + c.len_utf16() > 80 {
				chunks.push(std::mem::take(&mut chunk));
				units = 0;
			}
			chunk.push(c);
			units += c.len_utf16();
		}
		if !chunk.is_empty() {
			chunks.push(chunk);
		}
	}
	chunks
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn mock_brief_uses_the_last_user_turn_and_escapes_it() {
		let prompt = "## Conversation\nUser:\nfirst ask\nAssistant:\nok\nUser:\nA <b>launch</b> email & \"more\"\n\nRespond with the complete email HTML only";
		assert_eq!(
			extract_user_brief_for_mock(prompt),
			"A launch email &amp; &quot;more&quot;"
		);
		assert_eq!(extract_user_brief_for_mock("  "), "your request");
		assert_eq!(
			extract_user_brief_for_mock("plain brief ## secret section"),
			"plain brief"
		);
		let long = "word ".repeat(100);
		assert_eq!(extract_user_brief_for_mock(&long).chars().count(), 120);
	}

	#[test]
	fn mock_chunks_drop_newlines_like_the_ts_regex() {
		let chunks = mock_chunks("hello");
		assert!(chunks.iter().all(|c| c.encode_utf16().count() <= 80));
		assert!(chunks.iter().all(|c| !c.contains('\n')));
		let joined: String = chunks.concat();
		assert_eq!(joined, mock_template_html("hello").replace('\n', ""));
		assert!(joined.contains("{{first_name}}"));
		assert!(joined.contains("<strong>hello</strong>"));
	}
}
