//! `notes` route group, ported from `apps/backend/inbox/src/routes/notes/notes.routes.ts`.
//!
//! One file per endpoint; the controllers in `controllers.rs`, SQL in `db.rs`,
//! bodies in `models.rs`, errors in `errors.rs` and TypeBox limits in
//! `validate.rs`.

mod controllers;
pub mod create_note;
mod db;
pub mod delete_note;
mod errors;
pub mod list_notes;
pub mod models;
pub mod reorder_notes;
pub mod update_note;
mod validate;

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
	list_notes::list_notes,
	create_note::create_note,
	update_note::update_note,
	delete_note::delete_note,
	reorder_notes::reorder_notes,
))]
pub struct Doc;

/// `/v1/notes/{id}` alone, which `/v1/notes/reorder` falls through to for
/// the methods it does not serve (`routes::fall_through`).
fn id_routes() -> Router<AppState> {
	Router::new().route(
		"/v1/notes/{id}",
		patch(update_note::update_note).delete(delete_note::delete_note),
	)
}

/// This group's routes, relative to `/api/inbox`; merged in `app.rs`.
/// Trailing slashes are trimmed before routing, so `/v1/x/` is `/v1/x`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route(
			"/v1/notes",
			get(list_notes::list_notes).post(create_note::create_note),
		)
		.merge(id_routes())
		.route(
			"/v1/notes/reorder",
			post(reorder_notes::reorder_notes).merge(fall_through(
				MethodFilter::PATCH.or(MethodFilter::DELETE),
				id_routes,
			)),
		)
}
