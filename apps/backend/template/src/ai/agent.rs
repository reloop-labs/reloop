//! The agent run (`agent.controllers.ts`, `agent/tools.ts`): a fixed tool
//! sequence (snapshot → references → plan, or generate/revise → variables →
//! critique) reported as SSE events.
//!
//! Events are `data: {"type": ..., <payload>, "runId", "ts"}` frames, the TS
//! wire format. Tools are plain functions the server runs; nothing the model
//! returns can call a tool, name a URL to fetch or change the sequence.
//!
//! The run is a task feeding a bounded channel. When the client disconnects
//! the response body is dropped, which aborts the task and with it the
//! upstream request.

use std::{sync::Arc, sync::LazyLock, time::Duration};

use axum::response::sse::Event;
use futures_util::{Stream, StreamExt, stream};
use regex::Regex;
use serde_json::{Map, Value, json};
use tokio::{sync::mpsc, task::JoinHandle};

use super::{
	Ai,
	generate::{AiStreamInput, NO_VISION_REASON, vision_capability},
	llm::TextStream,
	prompts::{
		AGENT_HTML_SYSTEM, PLAN_SYSTEM, build_conversation_prompt, build_plan_prompt,
		extract_variables_from_html, fallback_plan, is_leaked_or_invalid_email_html, js_slice,
		last_user, now_base36, parse_plan_json, truthy,
	},
	types::{AgentMode, Attachment, ChatMessage, ChatRole, EditorSnapshot, Plan},
};

/// A whole agent run (at most three model calls' worth of work).
pub const RUN_DEADLINE: Duration = Duration::from_secs(300);
/// Events buffered for a slow client before the run waits for it.
const CHANNEL_CAPACITY: usize = 64;

/// The validated request, minus what the route consumed.
pub struct AgentRun {
	pub mode: AgentMode,
	pub messages: Vec<ChatMessage>,
	pub editor_snapshot: Option<EditorSnapshot>,
	pub attachments: Option<Vec<Attachment>>,
	pub execute_plan: Option<Plan>,
	pub model: Option<String>,
}

pub fn tool_label(tool: &str) -> &'static str {
	match tool {
		"get_editor_snapshot" => "Reading template context",
		"analyze_references" => "Analyzing reference images",
		"create_plan" => "Creating plan",
		"generate_email_html" => "Writing email HTML",
		"revise_email_html" => "Revising email HTML",
		"extract_variables" => "Extracting variables",
		"critique_email" => "Reviewing quality",
		_ => "Tool",
	}
}

/// `run_<ms base36>_<6 random base36>`. Not security relevant: run ids
/// only correlate events.
fn run_id() -> String {
	let random: String = cuid2::create_id().chars().rev().take(6).collect();
	format!("run_{}_{random}", now_base36())
}

struct Emitter {
	tx: mpsc::Sender<Event>,
	run_id: String,
}

impl Emitter {
	/// `emit({...partial, runId, ts})`. Fails when the client has gone.
	async fn emit(&self, kind: &str, payload: Value) -> Result<(), Gone> {
		let mut event = Map::new();
		event.insert("type".into(), kind.into());
		if let Value::Object(fields) = payload {
			event.extend(fields);
		}
		event.insert("runId".into(), self.run_id.clone().into());
		event.insert("ts".into(), chrono::Utc::now().timestamp_millis().into());
		let data = serde_json::to_string(&event).unwrap_or_default();
		self.tx
			.send(Event::default().data(data))
			.await
			.map_err(|_| Gone)
	}

	async fn text(&self, text: impl Into<String>) -> Result<(), Gone> {
		self.emit("text.delta", json!({"text": text.into()})).await
	}

	async fn step_started(&self, tool: &str) -> Result<(), Gone> {
		self.emit(
			"step.started",
			json!({"stepId": tool, "label": tool_label(tool), "tool": tool}),
		)
		.await
	}

	async fn step_finished(&self, tool: &str, ok: bool, summary: &str) -> Result<(), Gone> {
		self.emit(
			"step.finished",
			json!({
				"stepId": tool,
				"label": tool_label(tool),
				"tool": tool,
				"status": if ok { "ok" } else { "error" },
				"summary": summary,
			}),
		)
		.await
	}
}

/// The client disconnected; stop working.
#[derive(Debug)]
struct Gone;

fn image_urls(attachments: Option<&[Attachment]>) -> Vec<String> {
	static IMAGE_EXT: LazyLock<Regex> =
		LazyLock::new(|| Regex::new(r"(?i)\.(png|jpe?g|gif|webp)$").expect("valid regex"));
	attachments
		.unwrap_or_default()
		.iter()
		.filter(|a| a.mime.starts_with("image/") || IMAGE_EXT.is_match(&a.url))
		.map(|a| a.url.clone())
		.collect()
}

/// `cleanHtml`: strips a surrounding markdown fence.
fn clean_html(raw: &str) -> String {
	static START: LazyLock<Regex> =
		LazyLock::new(|| Regex::new(r"(?i)^```(?:html)?\s*").expect("valid regex"));
	static END: LazyLock<Regex> =
		LazyLock::new(|| Regex::new(r"(?i)\s*```$").expect("valid regex"));
	let s = START.replace(raw, "");
	END.replace(&s, "").trim().to_string()
}

/// `toLocaleString()` (en-US) of an integer.
fn grouped(n: usize) -> String {
	let digits = n.to_string();
	let mut out = String::new();
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

fn js_len(s: &str) -> usize {
	s.encode_utf16().count()
}

/// Reads a generation to the end. Deltas go to `emit_html` as `html.delta`
/// events; a failure ends the text early, as the AI SDK's `textStream` did.
async fn collect(mut text: TextStream, emitter: Option<&Emitter>) -> Result<String, Gone> {
	let mut acc = String::new();
	while let Some(item) = text.next().await {
		let Ok(chunk) = item else { break };
		if let Some(emitter) = emitter {
			emitter.emit("html.delta", json!({"text": chunk})).await?;
		}
		acc.push_str(&chunk);
	}
	Ok(acc)
}

pub struct Critique {
	pub score: i32,
	pub notes: Vec<String>,
}

/// `toolCritiqueEmail`: heuristic review, no model call.
pub fn critique_email(html: &str) -> Critique {
	static A: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<a[\s>]").expect("valid regex"));
	static STYLE: LazyLock<Regex> =
		LazyLock::new(|| Regex::new(r"(?i)style\s*=").expect("valid regex"));
	static TABLE: LazyLock<Regex> =
		LazyLock::new(|| Regex::new(r"(?i)<table[\s>]").expect("valid regex"));
	static DIV: LazyLock<Regex> =
		LazyLock::new(|| Regex::new(r"(?i)<div[\s>]").expect("valid regex"));
	let mut notes = Vec::new();
	let mut score = 100;
	if !A.is_match(html) {
		notes.push("No link/CTA found — consider adding a primary action".to_string());
		score -= 15;
	}
	if !html.contains("{{") {
		notes.push("No {{variables}} — personalization may improve engagement".into());
		score -= 5;
	}
	if !STYLE.is_match(html) {
		notes.push("Little inline CSS — email clients may render poorly".into());
		score -= 10;
	}
	let len = js_len(html);
	if len < 400 {
		notes.push("HTML is quite short — body copy may be thin".into());
		score -= 10;
	}
	if len > 80_000 {
		notes.push("HTML is very large — may hit ESP size limits".into());
		score -= 10;
	}
	if !TABLE.is_match(html) && !DIV.is_match(html) {
		notes.push("Unexpected root structure for email HTML".into());
		score -= 20;
	}
	if notes.is_empty() {
		notes.push("Structure looks solid for a transactional/marketing email".into());
	}
	Critique {
		score: score.clamp(0, 100),
		notes,
	}
}

/// `shouldRevise`: does this turn revise existing work?
pub fn should_revise(run: &AgentRun) -> bool {
	static REVISION: LazyLock<Regex> = LazyLock::new(|| {
		Regex::new(r"(?i)\b(make|change|update|revise|fix|tweak|adjust|bigger|smaller|color|green|red|blue|replace|remove|add|move)\b")
			.expect("valid regex")
	});
	let has_existing = run
		.editor_snapshot
		.as_ref()
		.and_then(|s| s.rendered_html_snippet.as_deref())
		.is_some_and(|s| !s.trim().is_empty());
	if !has_existing || run.execute_plan.is_some() {
		return false;
	}
	let user_turns = run
		.messages
		.iter()
		.filter(|m| m.role == ChatRole::User)
		.count();
	user_turns >= 2 || REVISION.is_match(last_user(&run.messages))
}

impl Ai {
	/// The agent's SSE events. Dropping the stream cancels the run.
	pub fn agent_events(
		self: &Arc<Self>,
		run: AgentRun,
	) -> impl Stream<Item = Event> + Send + 'static {
		let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
		let emitter = Emitter {
			tx,
			run_id: run_id(),
		};
		let ai = self.clone();
		let task = tokio::spawn(async move {
			let result = tokio::time::timeout(RUN_DEADLINE, ai.run_agent(&emitter, &run)).await;
			let message = match result {
				Ok(Ok(())) => return,
				Ok(Err(Gone)) => return,
				Err(_) => "Agent run timed out",
			};
			let _ = emitter.emit("error", json!({"message": message})).await;
			let _ = emitter
				.emit("run.finished", json!({"status": "error"}))
				.await;
		});
		let guard = AbortOnDrop(task);
		stream::unfold((rx, guard), |(mut rx, guard)| async move {
			let event = rx.recv().await?;
			Some((event, (rx, guard)))
		})
	}

	async fn run_agent(&self, e: &Emitter, run: &AgentRun) -> Result<(), Gone> {
		e.emit("run.started", json!({"mode": run.mode.as_str()}))
			.await?;

		// 1) Always read context.
		e.step_started("get_editor_snapshot").await?;
		let summary = snapshot_summary(run.editor_snapshot.as_ref());
		e.step_finished("get_editor_snapshot", true, &summary)
			.await?;
		e.text(format!("{summary}.\n")).await?;

		let attachments = run.attachments.as_deref();
		let images = image_urls(attachments);

		// 1b) Reference images / vision.
		if attachments.is_some_and(|a| !a.is_empty()) {
			e.step_started("analyze_references").await?;
			let (summary, warning, vision) = if images.is_empty() {
				("No reference images attached".to_string(), None, false)
			} else {
				match vision_capability(self) {
					None => (
						format!(
							"Attached {} image(s) but vision is unavailable — continuing text-only",
							images.len()
						),
						Some(NO_VISION_REASON),
						false,
					),
					Some((provider, model)) => (
						format!(
							"Using {provider}/{model} for {} reference image(s)",
							images.len()
						),
						None,
						true,
					),
				}
			};
			e.step_finished("analyze_references", true, &summary)
				.await?;
			e.text(format!("{summary}.\n")).await?;
			if let Some(warning) = warning {
				e.text(format!("⚠️ {warning}\n")).await?;
			} else if vision {
				e.text("I'll match layout and palette from your reference image(s).\n")
					.await?;
			}
		}

		// 2) Plan only.
		if run.mode == AgentMode::Plan && run.execute_plan.is_none() {
			e.text("I'll outline a plan before writing any HTML.\n")
				.await?;
			e.step_started("create_plan").await?;
			let prompt =
				build_plan_prompt(&run.messages, run.editor_snapshot.as_ref(), attachments);
			let stream = self
				.create_ai_stream(AiStreamInput {
					prompt: &prompt,
					system: PLAN_SYSTEM,
					model: run.model.as_deref(),
					api_key: None,
					images: &images,
				})
				.await;
			let raw = collect(stream.text, None).await?;
			let plan =
				parse_plan_json(&raw).unwrap_or_else(|| fallback_plan(last_user(&run.messages)));
			e.step_finished("create_plan", true, &plan.summary).await?;
			let summary = plan.summary.clone();
			e.emit("plan", json!({"plan": plan})).await?;
			e.text(format!(
				"\n**Plan ready:** {summary}\n\nReview the steps, then click **Execute plan** to generate the email."
			))
			.await?;
			return e.emit("run.finished", json!({"status": "planned"})).await;
		}

		// 3) Generate or revise HTML.
		let revise = should_revise(run);
		e.text(if run.execute_plan.is_some() {
			"Executing your plan and writing the email HTML…\n"
		} else if revise {
			"Revising the current template from your instructions…\n"
		} else {
			"Designing and writing the email HTML…\n"
		})
		.await?;

		let tool = if revise {
			"revise_email_html"
		} else {
			"generate_email_html"
		};
		e.step_started(tool).await?;
		let prior = run
			.editor_snapshot
			.as_ref()
			.and_then(|s| s.rendered_html_snippet.clone())
			.unwrap_or_default();
		let prompt = if revise {
			[
				"Revise the following email HTML according to the user instruction.",
				"Return ONLY the full updated HTML (no markdown fences).",
				"",
				"## User instruction",
				last_user(&run.messages),
				"",
				"## Previous HTML",
				js_slice(&prior, 14_000),
			]
			.join("\n")
		} else {
			build_conversation_prompt(
				&run.messages,
				run.editor_snapshot.as_ref(),
				attachments,
				run.execute_plan.as_ref(),
			)
		};
		let used_vision = !images.is_empty() && vision_capability(self).is_some();
		let stream = self
			.create_ai_stream(AiStreamInput {
				prompt: &prompt,
				system: AGENT_HTML_SYSTEM,
				model: run.model.as_deref(),
				api_key: None,
				images: &images,
			})
			.await;
		let html = clean_html(&collect(stream.text, Some(e)).await?);
		let (ok, html, summary) = html_result(revise, html, used_vision);
		e.step_finished(tool, ok, &summary).await?;

		let html = match (ok, html) {
			(true, Some(html)) if !html.is_empty() => html,
			_ => {
				let message = if summary.is_empty() {
					"Model returned empty HTML. Try again with a clearer brief.".to_string()
				} else {
					summary
				};
				e.emit("error", json!({"message": message})).await?;
				return e.emit("run.finished", json!({"status": "error"})).await;
			}
		};

		// 4) Extract variables.
		e.step_started("extract_variables").await?;
		let variables = extract_variables_from_html(&html);
		let summary = if variables.is_empty() {
			"No template variables detected".to_string()
		} else {
			format!("Found {}: {}", variables.len(), braces(&variables))
		};
		e.step_finished("extract_variables", true, &summary).await?;
		e.emit("variables", json!({"variables": variables})).await?;

		// 5) Critique.
		e.step_started("critique_email").await?;
		let critique = critique_email(&html);
		let summary = format!(
			"Quality score {}/100 · {}",
			critique.score, critique.notes[0]
		);
		e.step_finished("critique_email", true, &summary).await?;
		e.text(format!("\n{summary}")).await?;
		if critique.notes.len() > 1 {
			let extra: Vec<String> = critique.notes[1..]
				.iter()
				.map(|n| format!("· {n}"))
				.collect();
			e.text(format!("\n{}", extra.join("\n"))).await?;
		}

		// 6) Final HTML to apply.
		e.emit("html.final", json!({"html": html})).await?;
		e.text(if variables.is_empty() {
			"\n\nDone. You can refine with a follow-up message.".to_string()
		} else {
			format!("\n\nDone. Variables: {}.", braces(&variables))
		})
		.await?;
		e.emit("run.finished", json!({"status": "ok"})).await
	}
}

fn braces(variables: &[String]) -> String {
	variables
		.iter()
		.map(|v| format!("{{{{{v}}}}}"))
		.collect::<Vec<_>>()
		.join(", ")
}

/// `toolGetEditorSnapshot`'s summary.
fn snapshot_summary(snapshot: Option<&EditorSnapshot>) -> String {
	let default = EditorSnapshot::default();
	let snap = snapshot.unwrap_or(&default);
	let has_html = snap
		.rendered_html_snippet
		.as_deref()
		.is_some_and(|s| !s.trim().is_empty());
	if !has_html {
		return "Canvas is empty — generating a new template".into();
	}
	let has_vars = match &snap.variables {
		Some(Value::Array(items)) => !items.is_empty(),
		Some(other) => truthy(other),
		None => false,
	};
	let subject = snap
		.subject
		.as_deref()
		.filter(|s| !s.is_empty())
		.map(|s| format!("; subject “{s}”"))
		.unwrap_or_default();
	format!(
		"Editor has content{}{subject}",
		if has_vars { " and variables" } else { "" }
	)
}

/// The generate/revise tool's outcome: (ok, html to apply, summary).
fn html_result(revise: bool, html: String, used_vision: bool) -> (bool, Option<String>, String) {
	if html.is_empty() {
		let summary = if revise {
			"Revise produced empty HTML; kept previous"
		} else {
			"Model returned empty HTML"
		};
		return (false, None, summary.into());
	}
	if is_leaked_or_invalid_email_html(&html) {
		let summary = if revise {
			"Revise returned invalid/leaked content; previous HTML kept. Retry after checking OpenRouter/model config."
		} else {
			"Model returned invalid/leaked content (prompt dump). Check that OpenRouter/Ollama/Gemini/OpenAI is configured, then retry."
		};
		return (false, None, summary.into());
	}
	let n = grouped(js_len(&html));
	let summary = match (revise, used_vision) {
		(false, true) => format!("Generated {n} chars with vision references"),
		(false, false) => format!("Generated {n} characters of HTML"),
		(true, true) => format!("Revised with vision ({n} chars)"),
		(true, false) => format!("Revised HTML ({n} chars)"),
	};
	(true, Some(html), summary)
}

/// Aborts the run when the response stream is dropped.
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
	fn drop(&mut self) {
		self.0.abort();
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn critique_scores_like_ts() {
		let c = critique_email("<p>hi</p>");
		assert_eq!(c.score, 100 - 15 - 5 - 10 - 10 - 20);
		assert_eq!(
			c.notes[0],
			"No link/CTA found — consider adding a primary action"
		);
		let good = format!(
			"<table style=\"x\"><tr><td><a href=\"#\">{{{{name}}}}</a>{}</td></tr></table>",
			"x".repeat(400)
		);
		let c = critique_email(&good);
		assert_eq!(c.score, 100);
		assert_eq!(
			c.notes,
			vec!["Structure looks solid for a transactional/marketing email"]
		);
	}

	#[test]
	fn revision_detection() {
		let mut run = AgentRun {
			mode: AgentMode::Agent,
			messages: vec![ChatMessage {
				role: ChatRole::User,
				content: "Make the button green".into(),
			}],
			editor_snapshot: None,
			attachments: None,
			execute_plan: None,
			model: None,
		};
		assert!(!should_revise(&run));
		run.editor_snapshot = Some(EditorSnapshot {
			rendered_html_snippet: Some("<p>x</p>".into()),
			..Default::default()
		});
		assert!(should_revise(&run));
		run.messages[0].content = "A newsletter".into();
		assert!(!should_revise(&run));
	}

	#[test]
	fn summaries_and_helpers() {
		assert_eq!(grouped(1234567), "1,234,567");
		assert_eq!(grouped(999), "999");
		assert_eq!(clean_html("```html\n<p>x</p>\n```"), "<p>x</p>");
		assert_eq!(
			snapshot_summary(Some(&EditorSnapshot {
				subject: Some("Hello".into()),
				variables: Some(json!([])),
				rendered_html_snippet: Some("<p/>".into()),
				..Default::default()
			})),
			"Editor has content; subject “Hello”"
		);
		assert_eq!(
			snapshot_summary(None),
			"Canvas is empty — generating a new template"
		);
		assert_eq!(braces(&["a".into(), "b".into()]), "{{a}}, {{b}}");
		let urls = image_urls(Some(&[
			Attachment {
				url: "https://x/a.PNG".into(),
				mime: "application/octet-stream".into(),
				name: "a".into(),
			},
			Attachment {
				url: "https://x/doc".into(),
				mime: "application/pdf".into(),
				name: "d".into(),
			},
			Attachment {
				url: "https://x/b".into(),
				mime: "image/webp".into(),
				name: "b".into(),
			},
		]));
		assert_eq!(urls, vec!["https://x/a.PNG", "https://x/b"]);
	}
}
