//! AI provider settings. Names and defaults are the TS service's
//! (`template.config.ts`, `ai.controllers.ts`, `ai-guard.ts`), so existing
//! `.env` files keep working. The `*_BASE_URL` overrides are new: the AI SDK
//! hard-coded its provider hosts, and tests point them at a local server.

use reloop_service::config::{env_opt, env_or, env_parse};

use crate::config::env_int;

#[derive(Debug, Clone)]
pub struct AiConfig {
	/// `OLLAMA_BASE_URL`, no trailing slash.
	pub ollama_base_url: String,
	/// `GEMMA_MODEL`.
	pub gemma_model: String,
	/// `OPENROUTER_API_KEY`; empty means OpenRouter is off.
	pub openrouter_api_key: String,
	/// `OPENROUTER_MODEL`: the default model when OpenRouter is configured.
	pub openrouter_model: String,
	/// `VISION_MODEL` / `GEMINI_VISION_MODEL`.
	pub vision_model: String,
	/// `VISION_MAX_IMAGES`: reference images per agent turn.
	pub vision_max_images: usize,
	/// `GEMINI_API_KEY` / `GOOGLE_GENERATIVE_AI_API_KEY`.
	pub gemini_api_key: Option<String>,
	/// `OPENAI_API_KEY`.
	pub openai_api_key: Option<String>,
	/// `OPENAI_VISION_MODEL`.
	pub openai_vision_model: String,
	/// `AI_ALLOWED_MODELS`, comma-separated, added to the configured models.
	pub extra_allowed_models: Vec<String>,
	/// `BASE_URL`, sent to OpenRouter as `HTTP-Referer`.
	pub base_url: String,
	pub openrouter_base_url: String,
	pub openai_base_url: String,
	pub gemini_base_url: String,
	/// `TEMPLATE_AI_ORG_MAX` / `TEMPLATE_AI_USER_MAX` per
	/// `TEMPLATE_AI_WINDOW_SECONDS`.
	pub org_max: i64,
	pub user_max: i64,
	pub window_seconds: i64,
	/// Concurrent AI streams per organization / user (new; TS had none).
	pub streams_per_org: usize,
	pub streams_per_user: usize,
}

/// Upper bound on `VISION_MAX_IMAGES`: each image is up to 5 MB in memory
/// and in the upstream request.
const VISION_MAX_IMAGES_CAP: usize = 8;

fn trim_slash(url: String) -> String {
	url.trim_end_matches('/').to_string()
}

impl AiConfig {
	pub fn from_env() -> Self {
		Self {
			ollama_base_url: trim_slash(env_or("OLLAMA_BASE_URL", "http://localhost:11434")),
			gemma_model: env_or("GEMMA_MODEL", "gemma2:9b"),
			openrouter_api_key: env_or("OPENROUTER_API_KEY", ""),
			openrouter_model: env_or("OPENROUTER_MODEL", "inclusionai/ling-3.0-flash:free"),
			vision_model: env_opt("VISION_MODEL")
				.or_else(|| env_opt("GEMINI_VISION_MODEL"))
				.unwrap_or_else(|| "gemini-2.0-flash".into()),
			vision_max_images: env_parse("VISION_MAX_IMAGES", 4usize).min(VISION_MAX_IMAGES_CAP),
			gemini_api_key: env_opt("GEMINI_API_KEY")
				.or_else(|| env_opt("GOOGLE_GENERATIVE_AI_API_KEY")),
			openai_api_key: env_opt("OPENAI_API_KEY"),
			openai_vision_model: env_or("OPENAI_VISION_MODEL", "gpt-4o-mini"),
			extra_allowed_models: env_opt("AI_ALLOWED_MODELS")
				.map(|raw| raw.split(',').map(str::to_string).collect())
				.unwrap_or_default(),
			base_url: env_or("BASE_URL", "https://local.reloop.sh"),
			openrouter_base_url: trim_slash(env_or(
				"OPENROUTER_BASE_URL",
				"https://openrouter.ai/api/v1",
			)),
			openai_base_url: trim_slash(env_or("OPENAI_BASE_URL", "https://api.openai.com/v1")),
			gemini_base_url: trim_slash(env_or(
				"GEMINI_BASE_URL",
				"https://generativelanguage.googleapis.com/v1beta/openai",
			)),
			org_max: env_int("TEMPLATE_AI_ORG_MAX", 200),
			user_max: env_int("TEMPLATE_AI_USER_MAX", 50),
			window_seconds: env_int("TEMPLATE_AI_WINDOW_SECONDS", 3600),
			streams_per_org: env_int("TEMPLATE_AI_STREAMS_PER_ORG", 10) as usize,
			streams_per_user: env_int("TEMPLATE_AI_STREAMS_PER_USER", 3) as usize,
		}
	}

	pub fn openrouter_enabled(&self) -> bool {
		!self.openrouter_api_key.is_empty()
	}
}
