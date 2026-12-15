//! `drafts` route group, ported from `apps/backend/inbox/src/routes/drafts/drafts.routes.ts`.
//!
//! One file per endpoint; the controllers in `controllers.rs`, SQL in `db.rs`,
//! bodies in `models.rs`, errors in `errors.rs`. `de.rs` holds the TypeBox
//! optional-field deserializers the `notes` and `ai` groups share.

mod controllers;
pub mod create_draft;
mod db;
pub mod delete_draft;
mod errors;
pub mod get_draft;
pub mod list_drafts;
pub mod models;
pub mod update_draft;

use axum::{Router, routing::get};
use utoipa::OpenApi;

use crate::state::AppState;

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	list_drafts::list_drafts,
	create_draft::create_draft,
	get_draft::get_draft,
	update_draft::update_draft,
	delete_draft::delete_draft,
))]
pub struct Doc;

/// This group's routes, relative to `/api/inbox`; merged in `app.rs`.
/// Trailing slashes are trimmed before routing, so `/v1/x/` is `/v1/x`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route(
			"/v1/drafts",
			get(list_drafts::list_drafts).post(create_draft::create_draft),
		)
		.route(
			"/v1/drafts/{id}",
			get(get_draft::get_draft)
				.patch(update_draft::update_draft)
				.delete(delete_draft::delete_draft),
		)
}
