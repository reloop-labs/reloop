//! Request bodies of the AI routes (`ai.route.ts`, `agent/agent.route.ts`,
//! `agent/types.ts`) and their schema checks. A body that does not match is
//! a 422 whose `errors` point at the field (`/messages/0/content`); unknown
//! fields are ignored, as Elysia's normalizing TypeBox did.

use reloop_service::{ApiError, error::ApiFieldError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use super::guard::AI_LIMITS;

/// Lengths in UTF-16 units, as TypeBox and JavaScript count them.
pub fn js_len(text: &str) -> usize {
	text.encode_utf16().count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AiMode {
	TextStream,
	UiMessageStream,
	SseText,
	SseUi,
	TextResponse,
	UiMessageResponse,
	ManualSse,
}

/// `POST /v1/ai`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiBody {
	/// 1 to 8,000 characters.
	pub prompt: String,
	/// Must be on the server's allow-list; omit for the default.
	#[serde(default)]
	pub model: Option<String>,
	/// Your own Gemini or OpenAI key, used instead of the server's.
	#[serde(default)]
	pub api_key: Option<String>,
	/// Response format; defaults to `sse-text`.
	#[serde(default)]
	pub mode: Option<AiMode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AgentMode {
	Agent,
	Plan,
}

impl AgentMode {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Agent => "agent",
			Self::Plan => "plan",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
	User,
	Assistant,
	System,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ChatMessage {
	pub role: ChatRole,
	pub content: String,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct Attachment {
	pub url: String,
	pub mime: String,
	pub name: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EditorSnapshot {
	#[serde(default)]
	pub subject: Option<String>,
	#[serde(default)]
	pub preview_text: Option<String>,
	#[serde(default)]
	pub variables: Option<Value>,
	#[serde(default)]
	pub rendered_html_snippet: Option<String>,
	/// TipTap JSON string (optional, truncated by the client).
	#[serde(default)]
	pub content_json: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
pub struct PlanStep {
	pub id: String,
	pub title: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub detail: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
pub struct Plan {
	pub id: String,
	pub summary: String,
	pub steps: Vec<PlanStep>,
}

/// `POST /v1/ai/agent`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentBody {
	#[serde(default)]
	pub mode: Option<AgentMode>,
	/// 1 to 20 messages of 1 to 8,000 characters each.
	pub messages: Vec<ChatMessage>,
	#[serde(default)]
	pub template_id: Option<String>,
	#[serde(default)]
	pub editor_snapshot: Option<EditorSnapshot>,
	/// Public HTTPS PNG, JPEG, GIF or WebP files of at most 5 MB.
	#[serde(default)]
	pub attachments: Option<Vec<Attachment>>,
	/// An approved plan to execute (plan mode).
	#[serde(default)]
	pub execute_plan: Option<Plan>,
	#[serde(default)]
	pub model: Option<String>,
	/// Accepted for backwards compatibility and ignored: the agent's system
	/// prompts are fixed by the server.
	#[serde(default)]
	pub system: Option<String>,
}

#[derive(Default)]
struct Problems(Vec<ApiFieldError>);

impl Problems {
	fn add(&mut self, path: impl Into<String>, message: impl Into<String>) {
		self.0.push(ApiFieldError {
			path: path.into(),
			message: message.into(),
		});
	}

	fn len(&mut self, path: impl Into<String>, value: Option<&str>, min: usize, max: usize) {
		let Some(value) = value else { return };
		let n = js_len(value);
		if n < min {
			self.add(path, format!("must be at least {min} characters"));
		} else if n > max {
			self.add(path, format!("must be at most {max} characters"));
		}
	}

	fn finish<T>(self, value: T) -> Result<T, ApiError> {
		if self.0.is_empty() {
			Ok(value)
		} else {
			Err(ApiError::validation("body", self.0))
		}
	}
}

fn parse<T: serde::de::DeserializeOwned>(raw: &[u8]) -> Result<T, ApiError> {
	let invalid = |path: String, message: String| {
		let mut p = Problems::default();
		p.add(path, message);
		ApiError::validation("body", p.0)
	};
	let value: Value = serde_json::from_slice(raw)
		.map_err(|_| invalid("/".into(), "expected a JSON object".into()))?;
	if !value.is_object() {
		return Err(invalid("/".into(), "expected a JSON object".into()));
	}
	serde_path_to_error::deserialize(value).map_err(|error| {
		let mut path = String::new();
		for segment in error.path().iter() {
			use serde_path_to_error::Segment;
			match segment {
				Segment::Seq { index } => path.push_str(&format!("/{index}")),
				Segment::Map { key } => path.push_str(&format!("/{key}")),
				Segment::Enum { variant } => path.push_str(&format!("/{variant}")),
				Segment::Unknown => {}
			}
		}
		let message = error.inner().to_string();
		if let Some(field) = message
			.strip_prefix("missing field `")
			.and_then(|rest| rest.split('`').next())
		{
			path.push('/');
			path.push_str(field);
		}
		invalid(if path.is_empty() { "/".into() } else { path }, message)
	})
}

/// Parses and checks a `POST /v1/ai` body.
pub fn ai_body(raw: &[u8]) -> Result<AiBody, ApiError> {
	let body: AiBody = parse(raw)?;
	let mut p = Problems::default();
	p.len("/prompt", Some(&body.prompt), 1, AI_LIMITS.max_prompt_chars);
	p.len("/model", body.model.as_deref(), 0, 200);
	p.len("/apiKey", body.api_key.as_deref(), 0, 500);
	p.finish(body)
}

/// Parses and checks a `POST /v1/ai/agent` body.
pub fn agent_body(raw: &[u8], max_attachments: usize) -> Result<AgentBody, ApiError> {
	let body: AgentBody = parse(raw)?;
	let mut p = Problems::default();
	if body.messages.is_empty() {
		p.add("/messages", "must have at least 1 item");
	}
	if body.messages.len() > AI_LIMITS.max_messages {
		p.add(
			"/messages",
			format!("must have at most {} items", AI_LIMITS.max_messages),
		);
	}
	for (i, message) in body
		.messages
		.iter()
		.enumerate()
		.take(AI_LIMITS.max_messages)
	{
		p.len(
			format!("/messages/{i}/content"),
			Some(&message.content),
			1,
			AI_LIMITS.max_prompt_chars,
		);
	}
	p.len("/templateId", body.template_id.as_deref(), 0, 100);
	if let Some(attachments) = &body.attachments {
		if attachments.len() > max_attachments {
			p.add(
				"/attachments",
				format!("must have at most {max_attachments} items"),
			);
		}
		for (i, a) in attachments.iter().enumerate().take(max_attachments) {
			p.len(
				format!("/attachments/{i}/url"),
				Some(&a.url),
				1,
				AI_LIMITS.max_attachment_url_chars,
			);
			p.len(format!("/attachments/{i}/mime"), Some(&a.mime), 0, 100);
			p.len(format!("/attachments/{i}/name"), Some(&a.name), 0, 255);
		}
	}
	if let Some(plan) = &body.execute_plan {
		p.len("/executePlan/id", Some(&plan.id), 0, 100);
		p.len("/executePlan/summary", Some(&plan.summary), 0, 2_000);
		if plan.steps.is_empty() || plan.steps.len() > 20 {
			p.add("/executePlan/steps", "must have 1 to 20 items");
		}
		for (i, step) in plan.steps.iter().enumerate().take(20) {
			p.len(format!("/executePlan/steps/{i}/id"), Some(&step.id), 0, 100);
			p.len(
				format!("/executePlan/steps/{i}/title"),
				Some(&step.title),
				0,
				500,
			);
			p.len(
				format!("/executePlan/steps/{i}/detail"),
				step.detail.as_deref(),
				0,
				2_000,
			);
		}
	}
	p.len("/model", body.model.as_deref(), 0, 200);
	p.len("/system", body.system.as_deref(), 0, 8_000);
	p.finish(body)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ai_body_checks_lengths_and_modes() {
		let ok = ai_body(br#"{"prompt":"hi","mode":"text-stream","extra":1}"#).unwrap();
		assert_eq!(ok.mode, Some(AiMode::TextStream));
		let empty = ai_body(br#"{"prompt":""}"#).unwrap_err();
		assert_eq!(empty.status, 422);
		assert_eq!(empty.body.errors.as_ref().unwrap()[0].path, "/prompt");
		let long = "x".repeat(8_001);
		let err = ai_body(format!(r#"{{"prompt":"{long}"}}"#).as_bytes()).unwrap_err();
		assert_eq!(err.status, 422);
		let mode = ai_body(br#"{"prompt":"a","mode":"nope"}"#).unwrap_err();
		assert_eq!(mode.body.errors.as_ref().unwrap()[0].path, "/mode");
		let missing = ai_body(br#"{}"#).unwrap_err();
		assert_eq!(missing.body.errors.as_ref().unwrap()[0].path, "/prompt");
		assert_eq!(ai_body(b"not json").unwrap_err().status, 422);
		assert_eq!(ai_body(b"[]").unwrap_err().status, 422);
	}

	#[test]
	fn agent_body_checks_counts_and_nested_fields() {
		let ok = agent_body(
			br#"{"messages":[{"role":"user","content":"a"}],"editorSnapshot":{"subject":null}}"#,
			4,
		)
		.unwrap();
		assert!(ok.editor_snapshot.unwrap().subject.is_none());
		let none = agent_body(br#"{"messages":[]}"#, 4).unwrap_err();
		assert_eq!(none.body.errors.as_ref().unwrap()[0].path, "/messages");
		let many: Vec<String> = (0..21)
			.map(|_| r#"{"role":"user","content":"a"}"#.to_string())
			.collect();
		let err = agent_body(
			format!(r#"{{"messages":[{}]}}"#, many.join(",")).as_bytes(),
			4,
		)
		.unwrap_err();
		assert_eq!(err.status, 422);
		let role = agent_body(br#"{"messages":[{"role":"tool","content":"a"}]}"#, 4).unwrap_err();
		assert_eq!(
			role.body.errors.as_ref().unwrap()[0].path,
			"/messages/0/role"
		);
		let attachments = agent_body(
			br#"{"messages":[{"role":"user","content":"a"}],"attachments":[{"url":"https://a/b.png","mime":"image/png","name":"b"},{"url":"https://a/c.png","mime":"image/png","name":"c"}]}"#,
			1,
		)
		.unwrap_err();
		assert_eq!(
			attachments.body.errors.as_ref().unwrap()[0].path,
			"/attachments"
		);
		let plan = agent_body(
			br#"{"messages":[{"role":"user","content":"a"}],"executePlan":{"id":"p","summary":"s","steps":[]}}"#,
			4,
		)
		.unwrap_err();
		assert_eq!(
			plan.body.errors.as_ref().unwrap()[0].path,
			"/executePlan/steps"
		);
	}
}
