//! users routes, ported from `apps/backend/admin/src/routes/admin/`
//! `users/users.route.ts`, `users/users.controllers.ts`.
//!
//! One file per endpoint; SQL in `db.rs`, shapes in `models.rs`.

mod db;
mod detail;
mod list;
mod models;
mod suspect;

use axum::{
	Router,
	routing::{get, patch},
};
use utoipa::OpenApi;

use self::{detail::__path_get_user, list::__path_list_users, suspect::__path_update_user_suspect};
pub use self::{detail::get_user, list::list_users, suspect::update_user_suspect};
use crate::state::AppState;

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(list_users, get_user, update_user_suspect))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/users", get(list_users))
		.route("/v1/users/{userId}", get(get_user))
		.route("/v1/users/{userId}/suspect", patch(update_user_suspect))
}
