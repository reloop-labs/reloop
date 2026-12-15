//! Route groups. Each folder exposes `router()` and (for documented routes)
//! `Doc`; `app.rs` merges them.

pub mod ai;
pub mod compose;
pub mod drafts;
pub mod internal;
pub mod labels;
pub mod landing;
pub mod mailboxes;
pub mod messages;
pub mod notes;
pub mod threads;
pub mod webhooks;
pub mod ws;

use axum::{
	Router,
	extract::{Request, State},
	response::Response,
	routing::{MethodFilter, MethodRouter, on},
};
use tower::ServiceExt;

use crate::state::AppState;

/// Elysia keeps one route tree per method, so a method that a static path
/// (`/v1/messages/sent`) does not register fell through to the same
/// method's `/:id` route, with the segment as the id. Axum answers such a
/// method on the static path with the generic 404 instead; this hands the
/// `filter` methods to `routes` (the group's `{id}` route), which then
/// matches the static segment as `{id}`, as in TS.
pub(crate) fn fall_through(
	filter: MethodFilter,
	routes: fn() -> Router<AppState>,
) -> MethodRouter<AppState> {
	on(
		filter,
		move |State(state): State<AppState>, request: Request| async move {
			let response: Response = match routes().with_state(state).oneshot(request).await {
				Ok(response) => response,
				Err(never) => match never {},
			};
			response
		},
	)
}
