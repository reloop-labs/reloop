//! `GET /v1/{webhook_id}`: one webhook, secret masked.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth};

use super::{Call, webhook_response};
use crate::{audit::RequestInfo, models::WebhookResponse, state::AppState, validate};

/// Retrieves webhook
///
/// Retrieves a webhook by its ID
#[utoipa::path(
	get,
	path = "/v1/{webhook_id}",
	tag = "Webhooks",
	operation_id = "getApiWebhookV1ByWebhook_id",
	params(("webhook_id" = String, Path, description = "Webhook ID")),
	responses(
		(status = 200, body = WebhookResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_webhook(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(webhook_id): Path<String>,
	request: RequestInfo,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result: ApiResult<WebhookResponse> = async {
		validate::path_id("webhook_id", &webhook_id)?;
		// Never the plaintext: any member or restricted key can call this.
		webhook_response(&state, &webhook_id, call.organization_id()).await
	}
	.await;
	call.respond(StatusCode::OK, result)
}
