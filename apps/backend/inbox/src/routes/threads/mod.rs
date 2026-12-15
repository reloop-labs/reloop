//! `threads` route group, ported from `apps/backend/inbox/src/routes/threads/archive-thread`, `apps/backend/inbox/src/routes/threads/batch-threads`, `apps/backend/inbox/src/routes/threads/delete-thread`, `apps/backend/inbox/src/routes/threads/get-thread`, `apps/backend/inbox/src/routes/threads/get-thread-attachment`, `apps/backend/inbox/src/routes/threads/list-threads`, `apps/backend/inbox/src/routes/threads/mark-thread-read`, `apps/backend/inbox/src/routes/threads/restore-thread`, `apps/backend/inbox/src/routes/threads/toggle-thread-star`, `apps/backend/inbox/src/routes/threads/trash-thread`, `apps/backend/inbox/src/routes/threads/update-thread`.
//!
//! One file per endpoint. Put this group's SQL in `db.rs`, response bodies in
//! `models.rs` and its own errors in `errors.rs` (create them as needed).

pub mod archive_thread;
pub mod batch_threads;
pub mod delete_thread;
pub mod get_thread;
pub mod get_thread_attachment;
pub mod list_threads;
pub mod mark_thread_read;
pub mod restore_thread;
pub mod toggle_thread_star;
pub mod trash_thread;
pub mod update_thread;

pub mod errors;
pub mod models;

use axum::{
	Router,
	routing::{MethodFilter, get, patch, post},
};
use utoipa::OpenApi;

use super::fall_through;

use crate::state::AppState;

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	list_threads::list_threads,
	batch_threads::batch_threads,
	get_thread::get_thread,
	update_thread::update_thread,
	delete_thread::delete_thread,
	get_thread_attachment::get_thread_attachment,
	mark_thread_read::mark_thread_read,
	toggle_thread_star::toggle_thread_star,
	archive_thread::archive_thread,
	trash_thread::trash_thread,
	restore_thread::restore_thread,
))]
pub struct Doc;

/// `/v1/threads/{id}` alone, which `/v1/threads/batch` falls through to
/// for the methods it does not serve (`routes::fall_through`).
fn id_routes() -> Router<AppState> {
	Router::new().route(
		"/v1/threads/{id}",
		get(get_thread::get_thread)
			.patch(update_thread::update_thread)
			.delete(delete_thread::delete_thread),
	)
}

/// This group's routes, relative to `/api/inbox`; merged in `app.rs`.
/// Trailing slashes are trimmed before routing, so `/v1/x/` is `/v1/x`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/threads", get(list_threads::list_threads))
		.route(
			"/v1/threads/batch",
			post(batch_threads::batch_threads).merge(fall_through(
				MethodFilter::GET
					.or(MethodFilter::PATCH)
					.or(MethodFilter::DELETE),
				id_routes,
			)),
		)
		.merge(id_routes())
		.route(
			"/v1/threads/{id}/attachments/{attachmentId}",
			get(get_thread_attachment::get_thread_attachment),
		)
		.route(
			"/v1/threads/{id}/read",
			patch(mark_thread_read::mark_thread_read),
		)
		.route(
			"/v1/threads/{id}/star",
			patch(toggle_thread_star::toggle_thread_star),
		)
		.route(
			"/v1/threads/{id}/archive",
			post(archive_thread::archive_thread),
		)
		.route("/v1/threads/{id}/trash", post(trash_thread::trash_thread))
		.route(
			"/v1/threads/{id}/restore",
			post(restore_thread::restore_thread),
		)
}
