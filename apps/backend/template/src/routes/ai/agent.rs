//! `POST /v1/ai/agent`: the agent run as server-sent events.

use axum::{
	body::Bytes,
	extract::State,
	http::{HeaderValue, header},
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth, sse};

use crate::{
	ai::{agent::AgentRun, guard, types},
	state::AppState,
};

/// Agentic email template generation (SSE)
///
/// Multi-turn agent/plan harness. Streams step events, plan JSON, and HTML deltas for the template editor AI panel. The model must be on the server's allow-list; input size is capped and requests are rate-limited per organization and per user. Reference images must be public HTTPS PNG, JPEG, GIF or WebP files of at most 5 MB.
#[utoipa::path(
	post,
	path = "/v1/ai/agent",
	tags = ["Templates", "AI"],
	operation_id = "postApiTemplateV1AiAgent",
	request_body = crate::ai::types::AgentBody,
	responses(
		(status = 200, description = "`data: {\"type\", ..., \"runId\", \"ts\"}` events: `run.started`, `step.started`, `step.finished`, `plan`, `text.delta`, `html.delta`, `html.final`, `variables`, `error`, `run.finished`", content_type = "text/event-stream", body = String),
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
pub async fn agent(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	body: Bytes,
) -> ApiResult<Response> {
	let ai = &state.ai;
	let body = types::agent_body(&body, ai.config.vision_max_images)?;
	guard::assert_agent_input_size(&body)?;
	let model = guard::resolve_allowed_model(&ai.config, body.model.as_deref())?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let slot = ai.streams.acquire(organization_id, &ctx.user_id)?;
	guard::enforce(&state.redis, &ai.config, organization_id, &ctx.user_id).await?;

	// `system` and `templateId` are accepted and ignored, as in TS: the
	// agent's system prompts are fixed server-side.
	let run = AgentRun {
		mode: body.mode.unwrap_or(types::AgentMode::Agent),
		messages: body.messages,
		editor_snapshot: body.editor_snapshot,
		attachments: body.attachments,
		execute_plan: body.execute_plan,
		model,
	};
	let mut response = sse::response(slot, ai.agent_events(run));
	response.headers_mut().insert(
		header::X_CONTENT_TYPE_OPTIONS,
		HeaderValue::from_static("nosniff"),
	);
	Ok(response)
}
