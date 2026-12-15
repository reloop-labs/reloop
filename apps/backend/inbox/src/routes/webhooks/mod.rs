//! `webhooks` route group, ported from `apps/backend/inbox/src/routes/webhooks/webhooks.routes.ts`.
//!
//! One file per endpoint; each forwards to the webhook service through
//! `proxy.rs` (`webhooks.proxy.ts`) with the caller's credentials.

pub mod create_webhook;
pub mod delete_webhook;
pub mod get_webhook;
pub mod list_webhook_deliveries;
pub mod list_webhooks;
mod proxy;
pub mod retry_webhook_delivery;
pub mod update_webhook;

use axum::{
	Router,
	routing::{get, post},
};
use utoipa::OpenApi;

use crate::state::AppState;

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	create_webhook::create_webhook,
	list_webhooks::list_webhooks,
	get_webhook::get_webhook,
	update_webhook::update_webhook,
	delete_webhook::delete_webhook,
	list_webhook_deliveries::list_webhook_deliveries,
	retry_webhook_delivery::retry_webhook_delivery,
))]
pub struct Doc;

/// This group's routes, relative to `/api/inbox`; merged in `app.rs`.
/// Trailing slashes are trimmed before routing, so `/v1/x/` is `/v1/x`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route(
			"/v1/webhooks",
			post(create_webhook::create_webhook).get(list_webhooks::list_webhooks),
		)
		.route(
			"/v1/webhooks/{webhook_id}",
			get(get_webhook::get_webhook)
				.patch(update_webhook::update_webhook)
				.delete(delete_webhook::delete_webhook),
		)
		.route(
			"/v1/webhooks/{webhook_id}/deliveries",
			get(list_webhook_deliveries::list_webhook_deliveries),
		)
		.route(
			"/v1/webhooks/deliveries/{delivery_id}/retry",
			post(retry_webhook_delivery::retry_webhook_delivery),
		)
}
