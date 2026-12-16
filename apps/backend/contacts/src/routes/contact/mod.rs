//! Contact routes. Every one is served twice, like the TS service: at
//! `/api/contacts/<path>` (the original paths; the dashboard CSV import and
//! older SDKs use them, hidden from OpenAPI) and at `/api/contacts/v1/<path>`
//! (documented); `routes::router` mounts [`router`] at both.
//!
//! API keys restricted to some domains or addresses (`api_key_scope`) get
//! 403 on every contact route ([`shared::Call::require_full_access`]), as
//! do the property, group and channel routes except their definition reads
//! (list / get). The TS `fullAccess` macro applies the same rule.

pub mod activity;
pub mod channel_membership;
pub mod consent;
pub mod create;
pub mod delete;
pub mod errors;
pub mod field_changes;
pub mod get;
pub mod group_membership;
pub mod import;
pub mod list;
pub mod models;
pub mod properties;
pub mod shared;
pub mod update;
pub mod validate;

#[cfg(test)]
mod db_tests;

use axum::{
	Router,
	routing::{get, patch, post},
};
use utoipa::OpenApi;

use crate::state::AppState;

/// The contact routes. `routes::router` mounts them at the service root
/// and again under `/v1`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/create", post(create::create_contact))
		.route("/import", post(import::import_contacts))
		.route("/retrieve/{contact_id}", get(get::get_contact))
		.route("/list", get(list::list_contacts))
		.route(
			"/stats/subscription-activity",
			get(activity::subscription_activity),
		)
		.route(
			"/{contact_id}",
			patch(update::update_contact).delete(delete::delete_contact),
		)
		.route(
			"/channel/{channel_id}",
			post(channel_membership::add_contact_to_channel)
				.patch(channel_membership::update_contact_channel),
		)
		.route(
			"/group/{group_id}",
			post(group_membership::add_contact_to_group)
				.delete(group_membership::remove_contact_from_group),
		)
}

#[derive(OpenApi)]
#[openapi(paths(
	create::create_contact,
	import::import_contacts,
	get::get_contact,
	list::list_contacts,
	activity::subscription_activity,
	update::update_contact,
	delete::delete_contact,
	channel_membership::add_contact_to_channel,
	channel_membership::update_contact_channel,
	group_membership::add_contact_to_group,
	group_membership::remove_contact_from_group,
))]
struct ContactDoc;

/// The documented (`/v1`) contact paths, relative to `/api/contacts`.
pub fn openapi() -> utoipa::openapi::OpenApi {
	ContactDoc::openapi()
}
