//! `ai.controllers.ts`: the controllers and the response streams. The pure
//! logic lives in `prompts.rs`, the OpenRouter client in `llm.rs`.

use std::{convert::Infallible, time::Duration};

use axum::{
	body::{Body, Bytes},
	http::{HeaderValue, header},
	response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use reloop_service::{ApiError, ApiResult, scope::js_trim};

use super::{
	db, errors, llm,
	models::{ComposeBody, ReplyBody, SubjectBody, SubjectResponse},
	prompts::{self, ComposeInput, FromIdentity, PromptMessage},
};
use crate::{
	mailstore::{
		serialize::{ThreadMessageEmail, ThreadMessageItem},
		service::get_thread,
	},
	scope::UNRESTRICTED,
	state::AppState,
};

/// Delay between the fallback's chunks (`chunkedPlainTextStream`'s 14 ms).
pub const FALLBACK_CHUNK_DELAY: Duration = Duration::from_millis(14);

/// `getOpenRouter()`: `None` without `OPENROUTER_API_KEY`.
fn openrouter(state: &AppState, prompt: String) -> Option<llm::Request> {
	let api_key = &state.config.openrouter_api_key;
	(!api_key.is_empty()).then(|| llm::Request {
		api_key: api_key.clone(),
		model: state.config.openrouter_model.clone(),
		prompt,
	})
}

/// `callOpenRouterText`: the trimmed text, or `None` (not configured,
/// failed, or empty).
async fn call_openrouter_text(state: &AppState, prompt: String) -> Option<String> {
	let request = openrouter(state, prompt)?;
	match llm::generate_text(&request).await {
		Ok(text) => Some(js_trim(&text).to_string()).filter(|t| !t.is_empty()),
		Err(llm::Failed) => {
			tracing::warn!("[AI] OpenRouter request failed");
			None
		}
	}
}

/// `plainTextStreamResponse(chunkedPlainTextStream(text))`: the fallback
/// text in five-unit chunks, 14 ms apart.
fn fallback_response(text: &str) -> Response {
	let chunks = prompts::fallback_chunks(text);
	// TS enqueued a chunk, then waited: the first chunk goes out at once.
	let body = stream::iter(chunks.into_iter().enumerate()).then(|(index, chunk)| async move {
		if index > 0 {
			tokio::time::sleep(FALLBACK_CHUNK_DELAY).await;
		}
		Ok::<_, Infallible>(Bytes::from(chunk))
	});
	let mut response = Body::from_stream(body).into_response();
	let headers = response.headers_mut();
	headers.insert(
		header::CONTENT_TYPE,
		HeaderValue::from_static("text/plain; charset=utf-8"),
	);
	headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
	headers.insert(
		header::X_CONTENT_TYPE_OPTIONS,
		HeaderValue::from_static("nosniff"),
	);
	response
}

/// `streamText(...).toTextStreamResponse()`: 200 `text/plain` with the
/// model's text deltas.
fn openrouter_response(request: llm::Request) -> Response {
	let body = llm::stream_text(request).map(|text| Ok::<_, Infallible>(Bytes::from(text)));
	let mut response = Body::from_stream(body).into_response();
	response.headers_mut().insert(
		header::CONTENT_TYPE,
		HeaderValue::from_static("text/plain; charset=utf-8"),
	);
	response
}

/// `streamPlainTextFromPrompt`.
fn stream_plain_text_from_prompt(
	state: &AppState,
	prompt: String,
	fallback_text: &str,
) -> Response {
	match openrouter(state, prompt) {
		Some(request) => openrouter_response(request),
		None => fallback_response(fallback_text),
	}
}

/// `generateSubjectController`.
pub async fn generate_subject(state: &AppState, input: &SubjectBody) -> ApiResult<SubjectResponse> {
	// `input.body ?? input.text ?? ""`.
	let raw = input
		.body
		.as_deref()
		.or(input.text.as_deref())
		.unwrap_or_default();
	let text = js_trim(raw);
	if text.is_empty() {
		return Err(errors::subject_text_required());
	}
	if let Some(subject) = call_openrouter_text(state, prompts::subject_prompt(text)).await {
		let cleaned = prompts::clean_generated_subject(&subject);
		if !cleaned.is_empty() {
			return Ok(SubjectResponse { subject: cleaned });
		}
	}
	Ok(SubjectResponse {
		subject: prompts::clean_generated_subject(&prompts::heuristic_subject(text)),
	})
}

/// `generateComposeController`.
pub fn generate_compose(state: &AppState, input: &ComposeBody) -> ApiResult<Response> {
	let prompt = js_trim(input.prompt.as_deref().unwrap_or_default());
	let subject = input.subject.as_deref().map(js_trim).unwrap_or_default();
	// `to?.length || cc?.length` (bcc alone does not count).
	let has_recipients = input.to.as_ref().is_some_and(|t| !t.is_empty())
		|| input.cc.as_ref().is_some_and(|c| !c.is_empty());
	if prompt.is_empty() && subject.is_empty() && !has_recipients {
		return Err(errors::prompt_required());
	}
	let from = input.from.as_ref().map(|f| FromIdentity {
		email: f.email.clone(),
		name: f.name.clone(),
	});
	let (full_prompt, _) = prompts::build_compose_prompt(&ComposeInput {
		prompt: input.prompt.as_deref(),
		subject: input.subject.as_deref(),
		to: input.to.as_deref(),
		cc: input.cc.as_deref(),
		bcc: input.bcc.as_deref(),
		tone: input.tone.as_deref(),
		from: from.as_ref(),
	});
	Ok(stream_plain_text_from_prompt(
		state,
		full_prompt,
		&prompts::heuristic_compose_text(prompt, Some(subject)),
	))
}

/// A thread message as the reply prompt reads it (`HydratedThreadMessage`).
fn prompt_message(message: &ThreadMessageItem) -> PromptMessage {
	let mut out = PromptMessage {
		direction: message.direction.clone(),
		message_at: message.message_at.clone(),
		..PromptMessage::default()
	};
	match &message.email {
		ThreadMessageEmail::Inbound(email) => {
			out.from_email = Some(email.from_email.clone());
			out.from_name = email.from_name.clone();
			out.to_emails = email.to_emails.clone();
			out.cc_emails = email.cc_emails.clone();
			out.reply_to = email.reply_to.clone();
			out.text_body = email.text_body.clone();
			out.html_body = email.html_body.clone();
		}
		ThreadMessageEmail::Outbound(email) => {
			out.from_email = Some(email.from_email.clone());
			out.from_name = email.from_name.clone();
			out.to_emails = email.to_emails.clone();
			out.cc_emails = email.cc_emails.clone();
			out.text_body = email.text_body.clone();
			out.html_body = email.html_body.clone();
		}
	}
	out
}

/// `generateReplyController`.
pub async fn generate_reply(
	state: &AppState,
	organization_id: &str,
	input: &ReplyBody,
) -> ApiResult<Response> {
	let thread_id = js_trim(&input.thread_id);
	if thread_id.is_empty() {
		return Err(errors::thread_id_required());
	}
	// `getThreadController`: the route checked the API key scope.
	let detail = get_thread(state, organization_id, &UNRESTRICTED, thread_id).await?;
	if detail.messages.is_empty() {
		return Err(errors::thread_has_no_messages(thread_id));
	}
	let mailbox = if detail.thread.mailbox_id.is_empty() {
		None
	} else {
		db::mailbox_identity(&state.db, &detail.thread.mailbox_id, organization_id)
			.await
			.map_err(ApiError::internal)?
	};
	let messages: Vec<PromptMessage> = detail.messages.iter().map(prompt_message).collect();
	let thread_context = prompts::compact_thread_for_prompt(
		detail.thread.subject.as_deref(),
		&detail.thread.participants,
		mailbox.as_ref(),
		&messages,
	);
	let system_prompt = prompts::build_reply_system_prompt(
		input.tone.as_deref(),
		input.instruction.as_deref(),
		mailbox.as_ref(),
	);
	Ok(stream_plain_text_from_prompt(
		state,
		format!("{system_prompt}\n\n{thread_context}"),
		&prompts::heuristic_reply_text(&thread_context),
	))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test(start_paused = true)]
	async fn fallback_streams_plain_text_with_the_ts_headers() {
		let response = fallback_response("Hello world");
		assert_eq!(response.status(), 200);
		let headers = response.headers();
		assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=utf-8");
		assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
		assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
		let mut body = response.into_body().into_data_stream();
		let mut chunks = Vec::new();
		while let Some(chunk) = body.next().await {
			chunks.push(String::from_utf8(chunk.unwrap().to_vec()).unwrap());
		}
		assert_eq!(chunks, ["Hello", " worl", "d"]);
	}
}
