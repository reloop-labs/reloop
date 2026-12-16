//! Phishing and scam review: the `abuse_event` log the `abuse.suspected`
//! subscriber writes, the console's review queue, and restricting or
//! lifting an organization. The rules live in [`rules`] (pure) and
//! [`service`] (transactions shared with the subscriber); [`retention`]
//! clears old events' content.

mod db;
mod dismiss;
mod errors;
mod events;
mod lift;
pub mod models;
mod queue;
mod restrict;
pub mod retention;
pub mod rules;
pub mod service;
#[cfg(test)]
mod tests;

pub use db::{MemberRestriction, NewAbuseEvent, insert_event, restriction_for_member};

use axum::{
	Router,
	routing::{get, post},
};
use reloop_service::error::ApiFieldError;
use utoipa::OpenApi;

use self::{
	dismiss::__path_dismiss_event, events::__path_list_abuse_events, lift::__path_lift_restriction,
	queue::__path_abuse_queue, restrict::__path_restrict_organization,
};
pub use self::{
	dismiss::dismiss_event, events::list_abuse_events, lift::lift_restriction, queue::abuse_queue,
	restrict::restrict_organization,
};
use crate::{extract::js_len, state::AppState};

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	abuse_queue,
	list_abuse_events,
	restrict_organization,
	lift_restriction,
	dismiss_event
))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/abuse/queue", get(abuse_queue))
		.route("/v1/abuse/events", get(list_abuse_events))
		.route(
			"/v1/abuse/organizations/{organizationId}/restrict",
			post(restrict_organization),
		)
		.route(
			"/v1/abuse/organizations/{organizationId}/lift",
			post(lift_restriction),
		)
		.route("/v1/abuse/events/{eventId}/dismiss", post(dismiss_event))
}

/// Adds a 422 problem at `path` unless `value` is `min..=max` characters
/// long (TypeBox's `minLength`/`maxLength`).
fn check_length(
	problems: &mut Vec<ApiFieldError>,
	path: &str,
	value: &str,
	min: usize,
	max: usize,
) {
	if !(min..=max).contains(&js_len(value)) {
		problems.push(ApiFieldError {
			path: path.into(),
			message: format!("must be between {min} and {max} characters"),
		});
	}
}
