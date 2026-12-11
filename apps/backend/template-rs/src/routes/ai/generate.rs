//! `POST /v1/ai`: one generation, streamed in the format `mode` asks for.

use std::convert::Infallible;

use axum::{
	body::{Body, Bytes},
	extract::State,
	http::{HeaderValue, header},
	response::Response,
};
use futures_util::{Stream, StreamExt, stream};
use reloop_service::{ApiResult, auth::Auth, sse::SseSlot};
use serde_json::json;

use crate::{
	ai::{
		generate::{AiStream, AiStreamInput, DEFAULT_TEMPLATE_AI_SYSTEM, StreamKind},
		guard,
		llm::StreamFailed,
		types::{self, AiMode},
	},
	state::AppState,
};

/// Generate AI email template stream
///
/// Streams HTML email templates for the React Email editor. The model must be on the server's allow-list (omit it for the default); the system prompt is fixed by the server. Prompts are capped at 8,000 characters and requests are rate-limited per organization and per user.
#[utoipa::path(
	post,
	path = "/v1/ai",
	tags = ["Templates", "AI"],
	operation_id = "postApiTemplateV1Ai",
	request_body = crate::ai::types::AiBody,
	responses(
		(status = 200, description = "The generated HTML: SSE `data: \"<chunk>\"` frames ending in `data: [DONE]` (`sse-text`, the default), plain text (`text-stream`), or the AI SDK UI message stream (`ui-message-stream`)", content_type = "text/event-stream", body = String),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
		(status = 503, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn generate(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	body: Bytes,
) -> ApiResult<Response> {
	let ai = &state.ai;
	let body = types::ai_body(&body)?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	// Validate before metering so a rejected model doesn't burn quota.
	let model = guard::resolve_allowed_model(&ai.config, body.model.as_deref())?;
	let slot = ai.streams.acquire(organization_id, &ctx.user_id)?;
	guard::enforce(&state.redis, &ai.config, organization_id, &ctx.user_id).await?;

	// The system prompt is always the server's: a caller-chosen one would
	// turn this endpoint into a general-purpose LLM proxy on our keys.
	let stream = ai
		.create_ai_stream(AiStreamInput {
			prompt: &body.prompt,
			system: DEFAULT_TEMPLATE_AI_SYSTEM,
			model: model.as_deref(),
			api_key: body.api_key.as_deref(),
			images: &[],
		})
		.await;
	Ok(respond(body.mode.unwrap_or(AiMode::SseText), stream, slot))
}

/// The response for `mode`, holding `slot` until the body is dropped.
pub fn respond(mode: AiMode, stream: AiStream, slot: SseSlot) -> Response {
	let AiStream { kind, text } = stream;
	match (mode, kind) {
		(AiMode::TextStream | AiMode::TextResponse, _) => build(
			"text/plain; charset=utf-8",
			true,
			text.filter_map(|item| async move { item.ok().map(Bytes::from) }),
			slot,
		),
		(AiMode::UiMessageStream | AiMode::UiMessageResponse, StreamKind::Sdk) => {
			let mut response = build("text/event-stream", false, ui_message_stream(text), slot);
			response.headers_mut().insert(
				"x-vercel-ai-ui-message-stream",
				HeaderValue::from_static("v1"),
			);
			response
		}
		// TS piped the raw Ollama/mock text under an event-stream type.
		(AiMode::UiMessageStream | AiMode::UiMessageResponse, StreamKind::Raw) => build(
			"text/event-stream",
			false,
			text.filter_map(|item| async move { item.ok().map(Bytes::from) }),
			slot,
		),
		(AiMode::SseText | AiMode::SseUi | AiMode::ManualSse, _) => {
			let frames = text
				.filter_map(|item| async move {
					let chunk = item.ok()?;
					let json = serde_json::to_string(&chunk).ok()?;
					Some(Bytes::from(format!("data: {json}\n\n")))
				})
				.chain(stream::once(async {
					Bytes::from_static(b"data: [DONE]\n\n")
				}));
			build("text/event-stream", false, frames, slot)
		}
	}
}

/// The AI SDK's `toUIMessageStreamResponse` frames for a text-only run.
fn ui_message_stream(
	text: impl Stream<Item = Result<String, StreamFailed>> + Send + 'static,
) -> impl Stream<Item = Bytes> + Send + 'static {
	const ID: &str = "txt-0";
	let frame = |value: serde_json::Value| Bytes::from(format!("data: {value}\n\n"));
	let head = stream::iter([
		frame(json!({"type": "start"})),
		frame(json!({"type": "start-step"})),
		frame(json!({"type": "text-start", "id": ID})),
	]);
	let body = text.scan(false, move |failed, item| {
		let out = if *failed {
			None
		} else {
			Some(match item {
				Ok(delta) => frame(json!({"type": "text-delta", "id": ID, "delta": delta})),
				Err(StreamFailed) => {
					*failed = true;
					// The AI SDK's default `onError` text; upstream details stay out.
					frame(json!({"type": "error", "errorText": "An error occurred."}))
				}
			})
		};
		async move { out }
	});
	let tail = stream::iter([
		frame(json!({"type": "text-end", "id": ID})),
		frame(json!({"type": "finish-step"})),
		frame(json!({"type": "finish", "finishReason": "stop"})),
		Bytes::from_static(b"data: [DONE]\n\n"),
	]);
	head.chain(body).chain(tail)
}

fn build(
	content_type: &'static str,
	nosniff: bool,
	frames: impl Stream<Item = Bytes> + Send + 'static,
	slot: SseSlot,
) -> Response {
	// Ends on shutdown like the crate's SSE responses, and holds the slot
	// for exactly as long as the body lives.
	let frames = frames
		.take_until(Box::pin(reloop_service::shutdown::wait()))
		.map(move |frame| {
			let _slot = &slot;
			Ok::<_, Infallible>(frame)
		});
	let mut response = Response::new(Body::from_stream(frames));
	let headers = response.headers_mut();
	headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
	headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
	headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
	if nosniff {
		headers.insert(
			header::X_CONTENT_TYPE_OPTIONS,
			HeaderValue::from_static("nosniff"),
		);
	}
	response
}
