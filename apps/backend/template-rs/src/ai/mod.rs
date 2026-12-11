//! AI template generation: `POST /v1/ai` (a text stream) and
//! `POST /v1/ai/agent` (the SSE agent). Routes are in `routes/ai`.
//!
//! | Module | What it does | TS original |
//! | --- | --- | --- |
//! | [`config`] | Provider and limit env vars | `template.config.ts` |
//! | [`guard`] | Allow-list, input caps, per-org/user metering | `ai-guard.ts` |
//! | [`llm`] | OpenAI-compatible streaming client, bounded | AI SDK, Ollama reader |
//! | [`images`] | Reference images through the SSRF guard | `loadImageParts` |
//! | [`generate`] | Provider ladder and the mock fallback | `ai.controllers.ts` |
//! | [`prompts`] | Agent prompts and output parsing | `agent/prompts.ts` |
//! | [`agent`] | The agent's tool sequence as SSE events | `agent.controllers.ts`, `agent/tools.ts` |

pub mod agent;
pub mod config;
pub mod errors;
pub mod generate;
pub mod guard;
pub mod images;
pub mod llm;
pub mod prompts;
pub mod types;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use reloop_service::sse::{SseLimits, SseStreams};

use self::{config::AiConfig, images::ImagePolicy};

/// What the AI routes share; one per process, in `AppState::ai`.
pub struct Ai {
	pub config: AiConfig,
	/// Provider calls ([`llm::client`]). Never used for caller URLs: those
	/// go through `PinnedClient` ([`images`]).
	http: reqwest::Client,
	images: ImagePolicy,
	/// Open AI streams per organization and user.
	pub streams: Arc<SseStreams>,
}

impl Ai {
	pub fn new(config: AiConfig) -> anyhow::Result<Arc<Self>> {
		Self::with_policy(config, ImagePolicy::strict())
	}

	pub fn from_env() -> anyhow::Result<Arc<Self>> {
		Self::new(AiConfig::from_env())
	}

	fn with_policy(config: AiConfig, images: ImagePolicy) -> anyhow::Result<Arc<Self>> {
		let streams = SseStreams::new(SseLimits {
			per_organization: config.streams_per_org.max(1),
			per_user: config.streams_per_user.max(1),
		});
		Ok(Arc::new(Self {
			http: llm::client()?,
			config,
			images,
			streams,
		}))
	}
}
