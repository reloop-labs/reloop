//! `messages` route group, ported from `apps/backend/inbox/src/routes/messages/batch-get-messages`, `apps/backend/inbox/src/routes/messages/delete-message`, `apps/backend/inbox/src/routes/messages/get-message`, `apps/backend/inbox/src/routes/messages/get-message-attachment`, `apps/backend/inbox/src/routes/messages/get-message-attachment-content`, `apps/backend/inbox/src/routes/messages/get-raw-message`, `apps/backend/inbox/src/routes/messages/list-messages`, `apps/backend/inbox/src/routes/messages/list-sent-messages`, `apps/backend/inbox/src/routes/messages/mark-message-read`, `apps/backend/inbox/src/routes/messages/toggle-message-star`, `apps/backend/inbox/src/routes/messages/update-message`.
//!
//! One file per endpoint. This group's SQL is in `db.rs`, request and
//! response bodies in `models.rs` and its own errors in `errors.rs`.

pub mod batch_get_messages;
pub mod db;
pub mod delete_message;
pub mod errors;
pub mod get_message;
pub mod get_message_attachment;
pub mod get_message_attachment_content;
pub mod get_raw_message;
pub mod list_messages;
pub mod list_sent_messages;
pub mod mark_message_read;
pub mod models;
pub mod toggle_message_star;
pub mod update_message;

use axum::{
	Router,
	routing::{MethodFilter, get, patch, post},
};
use utoipa::OpenApi;

use super::fall_through;

use reloop_service::auth::AuthContext;

use crate::state::AppState;

/// The caller's organization (`auth: true` always resolves one).
pub(crate) fn organization_id(ctx: &AuthContext) -> &str {
	ctx.organization_id.as_deref().unwrap_or_default()
}

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	list_messages::list_messages,
	list_sent_messages::list_sent_messages,
	get_message::get_message,
	update_message::update_message,
	delete_message::delete_message,
	batch_get_messages::batch_get_messages,
	get_message_attachment::get_message_attachment,
	get_message_attachment_content::get_message_attachment_content,
	get_raw_message::get_raw_message,
	mark_message_read::mark_message_read,
	toggle_message_star::toggle_message_star,
))]
pub struct Doc;

/// `/v1/messages/{id}` alone: the static `/v1/messages/*` paths (here and
/// in `compose`) fall through to it for the methods they do not serve
/// (`routes::fall_through`).
pub(crate) fn id_routes() -> Router<AppState> {
	Router::new().route(
		"/v1/messages/{id}",
		get(get_message::get_message)
			.patch(update_message::update_message)
			.delete(delete_message::delete_message),
	)
}

/// This group's routes, relative to `/api/inbox`; merged in `app.rs`.
/// Trailing slashes are trimmed before routing, so `/v1/x/` is `/v1/x`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/messages", get(list_messages::list_messages))
		.route(
			"/v1/messages/sent",
			get(list_sent_messages::list_sent_messages).merge(fall_through(
				MethodFilter::PATCH.or(MethodFilter::DELETE),
				id_routes,
			)),
		)
		.merge(id_routes())
		.route(
			"/v1/messages/batch",
			post(batch_get_messages::batch_get_messages).merge(fall_through(
				MethodFilter::GET
					.or(MethodFilter::PATCH)
					.or(MethodFilter::DELETE),
				id_routes,
			)),
		)
		.route(
			"/v1/messages/{id}/attachments/{attachmentId}",
			get(get_message_attachment::get_message_attachment),
		)
		.route(
			"/v1/messages/{id}/attachments/{attachmentId}/content",
			get(get_message_attachment_content::get_message_attachment_content),
		)
		.route(
			"/v1/messages/{id}/raw",
			get(get_raw_message::get_raw_message),
		)
		.route(
			"/v1/messages/{id}/read",
			patch(mark_message_read::mark_message_read),
		)
		.route(
			"/v1/messages/{id}/star",
			patch(toggle_message_star::toggle_message_star),
		)
}
