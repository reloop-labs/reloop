//! Guard rails for the AI routes (`ai-guard.ts`). They spend the server's
//! paid LLM keys, so: the model is picked from a server-side allow-list, the
//! system prompt is always ours, input and output sizes are capped, and every
//! call is metered per organization and per user.

use std::{collections::HashSet, time::Duration};

use reloop_service::{ApiResult, cache::Redis};

use super::{
	config::AiConfig,
	errors,
	types::{AgentBody, js_len},
};
use crate::rate_limit::{self, CounterStore, Rule};

pub struct AiLimits {
	/// `/v1/ai` prompt, and each agent chat message.
	pub max_prompt_chars: usize,
	pub max_messages: usize,
	/// Everything the client sends that ends up in the prompt, combined.
	pub max_total_input_chars: usize,
	pub max_snapshot_chars: usize,
	pub max_attachment_url_chars: usize,
	pub max_output_tokens: u32,
	/// Reference images: bytes per image and accepted types.
	pub max_image_bytes: usize,
	pub image_types: &'static [&'static str],
	pub image_fetch_timeout: Duration,
}

pub const AI_LIMITS: AiLimits = AiLimits {
	max_prompt_chars: 8_000,
	max_messages: 20,
	max_total_input_chars: 60_000,
	max_snapshot_chars: 50_000,
	max_attachment_url_chars: 2_048,
	max_output_tokens: 8_000,
	max_image_bytes: 5 * 1024 * 1024,
	image_types: &["image/png", "image/jpeg", "image/gif", "image/webp"],
	image_fetch_timeout: Duration::from_secs(10),
};

/// Body limit of the AI routes: the input caps above, JSON-escaped, with
/// room to spare.
pub const AI_BODY_LIMIT: usize = 1024 * 1024;

/// Redis may not hold a metered request longer than this; past it the
/// request is refused (503) like any other limiter failure.
const LIMITER_DEADLINE: Duration = Duration::from_secs(2);

/// Models a caller may request: the ones this server is configured to use
/// plus `AI_ALLOWED_MODELS`, lowercased.
pub fn allowed_models(config: &AiConfig) -> HashSet<String> {
	[
		config.openrouter_model.as_str(),
		config.gemma_model.as_str(),
		config.vision_model.as_str(),
		config.openai_vision_model.as_str(),
	]
	.into_iter()
	.chain(config.extra_allowed_models.iter().map(String::as_str))
	.map(|m| m.trim().to_lowercase())
	.filter(|m| !m.is_empty())
	.collect()
}

/// The requested model if allowed, `None` for "use the default".
pub fn resolve_allowed_model(config: &AiConfig, model: Option<&str>) -> ApiResult<Option<String>> {
	let Some(trimmed) = model.map(str::trim).filter(|m| !m.is_empty()) else {
		return Ok(None);
	};
	if !allowed_models(config).contains(&trimmed.to_lowercase()) {
		// `slice(0, 100)` in UTF-16 units; chars are close enough and never
		// split a code point.
		let shown: String = trimmed.chars().take(100).collect();
		return Err(errors::model_not_allowed(&shown));
	}
	Ok(Some(trimmed.to_string()))
}

/// `JSON.stringify(value).length`.
fn json_len(value: &serde_json::Value) -> usize {
	serde_json::to_string(value).map_or(0, |s| js_len(&s))
}

/// Rejects agent requests whose combined prompt material is too large.
pub fn assert_agent_input_size(input: &AgentBody) -> ApiResult<()> {
	let snapshot_chars = input.editor_snapshot.as_ref().map_or(0, |snap| {
		let text = |s: &Option<String>| s.as_deref().map_or(0, js_len);
		text(&snap.subject)
			+ text(&snap.preview_text)
			+ text(&snap.rendered_html_snippet)
			+ text(&snap.content_json)
			+ snap.variables.as_ref().map_or(0, json_len)
	});
	if snapshot_chars > AI_LIMITS.max_snapshot_chars {
		return Err(errors::input_too_large(format!(
			"The editor snapshot is {snapshot_chars} characters; the limit is {}.",
			AI_LIMITS.max_snapshot_chars
		)));
	}
	let plan_chars = input.execute_plan.as_ref().map_or(0, |plan| {
		js_len(&plan.summary)
			+ plan
				.steps
				.iter()
				.map(|s| js_len(&s.title) + s.detail.as_deref().map_or(0, js_len))
				.sum::<usize>()
	});
	let attachment_chars: usize = input
		.attachments
		.iter()
		.flatten()
		.map(|a| js_len(&a.url) + js_len(&a.name) + js_len(&a.mime))
		.sum();
	let total = input
		.messages
		.iter()
		.map(|m| js_len(&m.content))
		.sum::<usize>()
		+ snapshot_chars
		+ plan_chars
		+ attachment_chars;
	if total > AI_LIMITS.max_total_input_chars {
		return Err(errors::input_too_large(format!(
			"The request carries {total} characters of prompt material; the limit is {}.",
			AI_LIMITS.max_total_input_chars
		)));
	}
	Ok(())
}

/// The org and user rules of `enforceAiRateLimits`; Redis keys
/// `template:rl:ai:org:<org>:<window>` and `template:rl:ai:user:<user>:<window>`.
pub fn rules(config: &AiConfig, organization_id: &str, user_id: &str) -> [Rule; 2] {
	[
		Rule {
			key: format!("ai:org:{organization_id}"),
			max: config.org_max,
			window_seconds: config.window_seconds,
		},
		Rule {
			key: format!("ai:user:{user_id}"),
			max: config.user_max,
			window_seconds: config.window_seconds,
		},
	]
}

/// One unit per AI request, against both the organization and the user.
/// Fails closed (503) when the counters cannot be reached in time.
pub async fn enforce_with(
	store: &impl CounterStore,
	config: &AiConfig,
	organization_id: &str,
	user_id: &str,
) -> ApiResult<()> {
	let rules = rules(config, organization_id, user_id);
	match tokio::time::timeout(
		LIMITER_DEADLINE,
		rate_limit::enforce(store, "AI generation", &rules),
	)
	.await
	{
		Ok(result) => result,
		Err(_) => {
			tracing::warn!("AI rate limiter timed out");
			Err(crate::errors::rate_limiter_unavailable())
		}
	}
}

pub async fn enforce(
	redis: &Redis,
	config: &AiConfig,
	organization_id: &str,
	user_id: &str,
) -> ApiResult<()> {
	enforce_with(redis, config, organization_id, user_id).await
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		ai::types::{Attachment, ChatMessage, ChatRole, EditorSnapshot},
		rate_limit::tests::MemoryCounters,
	};

	pub fn config() -> AiConfig {
		let mut config = AiConfig::from_env();
		config.openrouter_model = "inclusionai/ling-3.0-flash:free".into();
		config.gemma_model = "gemma2:9b".into();
		config.vision_model = "gemini-2.0-flash".into();
		config.openai_vision_model = "gpt-4o-mini".into();
		config.extra_allowed_models = vec![" Extra/Model ".into(), "".into()];
		config.org_max = 3;
		config.user_max = 2;
		config.window_seconds = 3600;
		config
	}

	#[test]
	fn allow_list_is_case_insensitive_and_keeps_the_callers_spelling() {
		let config = config();
		assert_eq!(resolve_allowed_model(&config, None).unwrap(), None);
		assert_eq!(resolve_allowed_model(&config, Some("  ")).unwrap(), None);
		assert_eq!(
			resolve_allowed_model(&config, Some(" GPT-4o-mini ")).unwrap(),
			Some("GPT-4o-mini".into())
		);
		assert_eq!(
			resolve_allowed_model(&config, Some("extra/model")).unwrap(),
			Some("extra/model".into())
		);
		let err = resolve_allowed_model(&config, Some("openai/gpt-4o")).unwrap_err();
		assert_eq!(err.status, 400);
		assert_eq!(err.body.message, "AI model not allowed");
		assert_eq!(
			err.body.why.as_deref(),
			Some("The model \"openai/gpt-4o\" is not on this server's allow-list.")
		);
	}

	fn body(messages: usize, chars: usize) -> AgentBody {
		AgentBody {
			mode: None,
			messages: (0..messages)
				.map(|_| ChatMessage {
					role: ChatRole::User,
					content: "x".repeat(chars),
				})
				.collect(),
			template_id: None,
			editor_snapshot: None,
			attachments: None,
			execute_plan: None,
			model: None,
			system: None,
		}
	}

	#[test]
	fn input_size_caps_snapshot_and_total() {
		assert!(assert_agent_input_size(&body(7, 8_000)).is_ok());
		let err = assert_agent_input_size(&body(8, 8_000)).unwrap_err();
		assert_eq!(err.body.message, "AI request too large");
		assert_eq!(
			err.body.why.as_deref(),
			Some("The request carries 64000 characters of prompt material; the limit is 60000.")
		);
		let mut snap = body(1, 1);
		snap.editor_snapshot = Some(EditorSnapshot {
			rendered_html_snippet: Some("x".repeat(49_990)),
			variables: Some(serde_json::json!(["abcdefghij"])),
			..Default::default()
		});
		let err = assert_agent_input_size(&snap).unwrap_err();
		assert_eq!(
			err.body.why.as_deref(),
			Some("The editor snapshot is 50004 characters; the limit is 50000.")
		);
		let mut attachments = body(1, 59_990);
		attachments.attachments = Some(vec![Attachment {
			url: "https://x/y.png".into(),
			mime: "image/png".into(),
			name: "y".into(),
		}]);
		assert!(assert_agent_input_size(&attachments).is_err());
	}

	#[tokio::test]
	async fn meters_per_org_and_user_with_the_ts_keys() {
		let store = MemoryCounters::default();
		let config = config();
		assert!(enforce_with(&store, &config, "org_1", "u1").await.is_ok());
		assert!(enforce_with(&store, &config, "org_1", "u1").await.is_ok());
		let err = enforce_with(&store, &config, "org_1", "u1")
			.await
			.unwrap_err();
		assert_eq!(err.status, 429);
		assert_eq!(
			err.body.why.as_deref(),
			Some("The AI generation limit for this organization or user was reached.")
		);
		// Org now at 3; another user hits the org cap next.
		assert!(enforce_with(&store, &config, "org_1", "u2").await.is_err());
		let keys: Vec<String> = store.counts.lock().unwrap().keys().cloned().collect();
		let window = chrono::Utc::now().timestamp() / 3600;
		assert!(keys.contains(&format!("template:rl:ai:org:org_1:{window}")));
		assert!(keys.contains(&format!("template:rl:ai:user:u1:{window}")));

		let down = MemoryCounters {
			fail: true,
			..Default::default()
		};
		let err = enforce_with(&down, &config, "org_1", "u1")
			.await
			.unwrap_err();
		assert_eq!(err.status, 503);
	}
}
