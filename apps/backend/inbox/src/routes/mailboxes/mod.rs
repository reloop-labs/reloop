//! `mailboxes` route group, ported from `apps/backend/inbox/src/routes/mailbox/create-mailbox`, `apps/backend/inbox/src/routes/mailbox/delete-mailbox`, `apps/backend/inbox/src/routes/mailbox/get-mailbox`, `apps/backend/inbox/src/routes/mailbox/list-mailboxes`, `apps/backend/inbox/src/routes/mailbox/selected-mailbox`, `apps/backend/inbox/src/routes/mailbox/update-mailbox`.
//!
//! One file per endpoint. Put this group's SQL in `db.rs`, response bodies in
//! `models.rs` and its own errors in `errors.rs` (create them as needed).

pub mod create_mailbox;
pub mod delete_mailbox;
pub mod get_mailbox;
pub mod get_selected_mailbox;
pub mod list_mailboxes;
pub mod save_selected_mailbox;
pub mod update_mailbox;

pub mod db;
pub mod errors;
pub mod models;
#[cfg(test)]
mod tests;

use axum::{
	Router,
	routing::{MethodFilter, get, post},
};
use utoipa::OpenApi;

use super::fall_through;

use crate::state::AppState;

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	list_mailboxes::list_mailboxes,
	get_selected_mailbox::get_selected_mailbox,
	save_selected_mailbox::save_selected_mailbox,
	get_mailbox::get_mailbox,
	update_mailbox::update_mailbox,
	delete_mailbox::delete_mailbox,
	create_mailbox::create_mailbox,
))]
pub struct Doc;

/// `/v1/mailboxes/{id}` alone, which the static `/v1/mailboxes/*` paths
/// fall through to for the methods they do not serve
/// (`routes::fall_through`).
fn id_routes() -> Router<AppState> {
	Router::new().route(
		"/v1/mailboxes/{id}",
		get(get_mailbox::get_mailbox)
			.patch(update_mailbox::update_mailbox)
			.delete(delete_mailbox::delete_mailbox),
	)
}

/// This group's routes, relative to `/api/inbox`; merged in `app.rs`.
/// Trailing slashes are trimmed before routing, so `/v1/x/` is `/v1/x`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route(
			"/v1/mailboxes/list",
			get(list_mailboxes::list_mailboxes).merge(fall_through(
				MethodFilter::PATCH.or(MethodFilter::DELETE),
				id_routes,
			)),
		)
		.route(
			"/v1/mailboxes/selected",
			get(get_selected_mailbox::get_selected_mailbox)
				.put(save_selected_mailbox::save_selected_mailbox)
				.merge(fall_through(
					MethodFilter::PATCH.or(MethodFilter::DELETE),
					id_routes,
				)),
		)
		.merge(id_routes())
		.route(
			"/v1/mailboxes/create",
			post(create_mailbox::create_mailbox).merge(fall_through(
				MethodFilter::GET
					.or(MethodFilter::PATCH)
					.or(MethodFilter::DELETE),
				id_routes,
			)),
		)
}
