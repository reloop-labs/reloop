//! `POST /v1/ai` and `POST /v1/ai/agent`. The logic is in `crate::ai`.
//!
//! Wiring (`app.rs`): `.merge(routes::ai::router())` in `router()`, and
//! `spec.merge(routes::ai::AiApiDoc::openapi())` before the paths are
//! prefixed in `openapi()`.

pub mod agent;
pub mod generate;
pub mod rooms;

use axum::{Router, extract::DefaultBodyLimit, routing::post};
use utoipa::OpenApi;

use crate::{
	ai::{
		guard::AI_BODY_LIMIT,
		types::{
			AgentBody, AgentMode, AiBody, AiMode, Attachment, ChatMessage, ChatRole,
			EditorSnapshot, Plan, PlanStep,
		},
	},
	state::AppState,
};

#[derive(OpenApi)]
#[openapi(
	paths(generate::generate, agent::agent),
	components(schemas(
		AiBody,
		AiMode,
		AgentBody,
		AgentMode,
		ChatMessage,
		ChatRole,
		Attachment,
		EditorSnapshot,
		Plan,
		PlanStep,
	)),
	tags((name = "AI"))
)]
pub struct AiApiDoc;

/// The AI routes, relative to `/api/template`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/ai", post(generate::generate))
		.route("/v1/ai/agent", post(agent::agent))
		.merge(rooms::router::<crate::collab::Hub>())
		.layer(DefaultBodyLimit::max(AI_BODY_LIMIT))
}

#[cfg(test)]
mod tests {
	#[test]
	fn openapi_lists_the_ai_routes_with_elysia_operation_ids() {
		let spec = crate::app::openapi();
		for (path, id) in [
			("/api/template/v1/ai", "postApiTemplateV1Ai"),
			("/api/template/v1/ai/agent", "postApiTemplateV1AiAgent"),
		] {
			let op = spec.paths.paths[path].post.as_ref().unwrap();
			assert_eq!(op.operation_id.as_deref(), Some(id));
			assert!(op.summary.is_some() && op.description.is_some());
		}
		// The room routes were hidden in TS.
		assert!(
			spec.paths
				.paths
				.keys()
				.all(|p| !p.contains("/rooms") && !p.contains("/docs"))
		);
	}
}
