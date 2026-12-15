//! `labels` route group, ported from `apps/backend/inbox/src/routes/labels/labels.routes.ts`.
//!
//! One file per endpoint. Put this group's SQL in `db.rs`, response bodies in
//! `models.rs` and its own errors in `errors.rs` (create them as needed).

pub mod assign_label;
pub mod create_label;
pub mod delete_label;
pub mod list_label_thread_ids;
pub mod list_labels;
pub mod list_thread_labels;
pub mod unassign_label;
pub mod update_label;

pub mod db;
pub mod errors;
pub mod models;

use axum::{
	Router,
	routing::{get, patch, post},
};
use utoipa::OpenApi;

use crate::state::AppState;

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	list_labels::list_labels,
	create_label::create_label,
	update_label::update_label,
	delete_label::delete_label,
	list_label_thread_ids::list_label_thread_ids,
	list_thread_labels::list_thread_labels,
	assign_label::assign_label,
	unassign_label::unassign_label,
))]
pub struct Doc;

/// This group's routes, relative to `/api/inbox`; merged in `app.rs`.
/// Trailing slashes are trimmed before routing, so `/v1/x/` is `/v1/x`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route(
			"/v1/labels",
			get(list_labels::list_labels).post(create_label::create_label),
		)
		.route(
			"/v1/labels/{id}",
			patch(update_label::update_label).delete(delete_label::delete_label),
		)
		.route(
			"/v1/labels/{id}/threads",
			get(list_label_thread_ids::list_label_thread_ids),
		)
		.route(
			"/v1/labels/threads/{threadId}",
			get(list_thread_labels::list_thread_labels),
		)
		.route(
			"/v1/labels/threads/{threadId}/assign",
			post(assign_label::assign_label),
		)
		.route(
			"/v1/labels/threads/{threadId}/unassign",
			post(unassign_label::unassign_label),
		)
}
