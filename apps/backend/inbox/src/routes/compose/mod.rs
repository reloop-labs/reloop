//! `compose` route group, ported from `apps/backend/inbox/src/routes/messages/cancel-pending`, `apps/backend/inbox/src/routes/messages/forward-message`, `apps/backend/inbox/src/routes/messages/reply-all-to-message`, `apps/backend/inbox/src/routes/messages/reply-to-message`, `apps/backend/inbox/src/routes/messages/send-message`.
//!
//! One file per endpoint. This group's SQL is in `db.rs`, request and
//! response bodies in `models.rs`, its own errors in `errors.rs` and the
//! helpers the reply / forward controllers share in `shared.rs`. The mail
//! service call itself is `crate::mail_send`.

pub mod cancel_pending;
mod db;
mod errors;
pub mod forward_message;
pub mod models;
pub mod reply_all_to_message;
pub mod reply_to_message;
pub mod send_message;
mod shared;

use axum::{
	Router,
	routing::{MethodFilter, post},
};
use utoipa::OpenApi;

use super::fall_through;

use crate::state::AppState;

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	send_message::send_message,
	cancel_pending::cancel_pending,
	reply_to_message::reply_to_message,
	reply_all_to_message::reply_all_to_message,
	forward_message::forward_message,
))]
pub struct Doc;

/// This group's routes, relative to `/api/inbox`; merged in `app.rs`.
/// Trailing slashes are trimmed before routing, so `/v1/x/` is `/v1/x`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route(
			"/v1/messages/send",
			post(send_message::send_message).merge(fall_through(
				MethodFilter::GET
					.or(MethodFilter::PATCH)
					.or(MethodFilter::DELETE),
				super::messages::id_routes,
			)),
		)
		.route(
			"/v1/messages/pending/{id}/cancel",
			post(cancel_pending::cancel_pending),
		)
		.route(
			"/v1/messages/{id}/reply",
			post(reply_to_message::reply_to_message),
		)
		.route(
			"/v1/messages/{id}/reply-all",
			post(reply_all_to_message::reply_all_to_message),
		)
		.route(
			"/v1/messages/{id}/forward",
			post(forward_message::forward_message),
		)
}
