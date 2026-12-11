//! `DELETE /v1/{id}`: soft delete.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::{ApiResult, auth::Auth};

use super::Call;
use crate::{
	audit::RequestInfo, db, errors, models::DeleteWebhookResponse, state::AppState, validate,
};

/// Delete webhook
///
/// Soft deletes a webhook by its ID
#[utoipa::path(
	delete,
	path = "/v1/{id}",
	tag = "Webhooks",
	operation_id = "deleteApiWebhookV1ById",
	params(("id" = String, Path, description = "Webhook ID")),
	responses(
		(status = 200, body = DeleteWebhookResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn delete_webhook(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
	request: RequestInfo,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result: ApiResult<DeleteWebhookResponse> = async {
		validate::path_id("id", &id)?;
		let deleted = db::soft_delete_webhook(&state.db, &id, call.organization_id())
			.await
			.map_err(|error| {
				tracing::error!(error = %error, webhook_id = %id, "Error deleting webhook");
				errors::delete_failed(&id)
			})?;
		if !deleted {
			return Err(errors::not_found(&id));
		}
		Ok(DeleteWebhookResponse {
			id: id.clone(),
			message: "Webhook deleted successfully".into(),
		})
	}
	.await;
	call.respond_audited(StatusCode::OK, "deleted", result)
}
