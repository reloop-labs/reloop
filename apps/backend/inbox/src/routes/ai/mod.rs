//! `ai` route group, ported from `apps/backend/inbox/src/routes/ai/ai.routes.ts`.
//!
//! One file per endpoint; the controllers in `controllers.rs`, prompts and
//! heuristics in `prompts.rs`, the OpenRouter client (replacing the AI SDK)
//! in `llm.rs`, bodies in `models.rs`, errors in `errors.rs`.

mod controllers;
mod db;
mod errors;
pub mod generate_compose;
pub mod generate_reply;
pub mod generate_subject;
mod llm;
pub mod models;
mod prompts;
pub mod update_subject;

use axum::{Router, routing::post};
use utoipa::OpenApi;

use crate::state::AppState;

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	generate_subject::generate_subject,
	update_subject::update_subject,
	generate_compose::generate_compose,
	generate_reply::generate_reply,
))]
pub struct Doc;

/// This group's routes, relative to `/api/inbox`; merged in `app.rs`.
/// Trailing slashes are trimmed before routing, so `/v1/x/` is `/v1/x`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/ai/subject", post(generate_subject::generate_subject))
		.route(
			"/v1/ai/update-subject",
			post(update_subject::update_subject),
		)
		.route("/v1/ai/compose", post(generate_compose::generate_compose))
		.route("/v1/ai/reply", post(generate_reply::generate_reply))
}
