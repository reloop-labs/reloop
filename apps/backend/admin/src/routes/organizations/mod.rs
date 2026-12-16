//! organizations routes, ported from `apps/backend/admin/src/routes/admin/`
//! `organizations/organizations.route.ts`, `organizations.controllers.ts`,
//! `convert-plan.controllers.ts` and `downgrade-plan.controllers.ts`.
//!
//! One file per endpoint; SQL in `db.rs`, shapes in `models.rs`, billing
//! rules (shared with the users and credits groups) in `billing.rs`.

pub(crate) mod billing;
mod convert_plan;
mod db;
mod detail;
mod downgrade_plan;
mod errors;
mod list;
pub(crate) mod models;
pub(crate) mod status;
pub(crate) mod suspect;
#[cfg(test)]
pub(crate) mod tests;

use axum::{
	Router,
	routing::{get, patch, post},
};
use utoipa::OpenApi;

use self::{
	convert_plan::__path_convert_plan, detail::__path_get_organization,
	downgrade_plan::__path_downgrade_plan, list::__path_list_organizations,
	status::__path_update_organization_status, suspect::__path_update_organization_suspect,
};
pub use self::{
	convert_plan::convert_plan, detail::get_organization, downgrade_plan::downgrade_plan,
	list::list_organizations, status::update_organization_status,
	suspect::update_organization_suspect,
};
use crate::state::AppState;

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	list_organizations,
	get_organization,
	update_organization_status,
	convert_plan,
	downgrade_plan,
	update_organization_suspect
))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/organizations", get(list_organizations))
		.route("/v1/organizations/{organizationId}", get(get_organization))
		.route(
			"/v1/organizations/{organizationId}/status",
			patch(update_organization_status),
		)
		.route(
			"/v1/organizations/{organizationId}/convert-plan",
			post(convert_plan),
		)
		.route(
			"/v1/organizations/{organizationId}/downgrade-plan",
			post(downgrade_plan),
		)
		.route(
			"/v1/organizations/{organizationId}/suspect",
			patch(update_organization_suspect),
		)
}
