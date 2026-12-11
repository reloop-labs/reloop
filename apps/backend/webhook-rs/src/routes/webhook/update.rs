//! `PATCH /v1/{webhook_id}`: change settings and/or replace subscriptions.
//! Setting `secret` needs a privileged caller; the response masks it.

use axum::{
	body::Bytes,
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::{ApiError, ApiResult, auth::Auth};
use serde_json::Value;

use super::{Call, webhook_response};
use crate::{
	audit::RequestInfo,
	db, errors,
	models::{UpdateWebhookBody, WebhookChanges, WebhookResponse},
	state::AppState,
	validate::{self, UrlPolicy},
};

/// Update webhook
///
/// Updates a webhook by its ID. The response returns the secret masked. Changing `secret` requires an organization owner or admin, or an API key without address restrictions.
#[utoipa::path(
	patch,
	path = "/v1/{webhook_id}",
	tag = "Webhooks",
	operation_id = "patchApiWebhookV1ByWebhook_id",
	params(("webhook_id" = String, Path, description = "Webhook ID")),
	request_body = UpdateWebhookBody,
	responses(
		(status = 200, body = WebhookResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn update_webhook(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(webhook_id): Path<String>,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result: ApiResult<WebhookResponse> = async {
		validate::path_id("webhook_id", &webhook_id)?;
		let body = call.json_body(&body)?;
		let input = validate::update_body(body.as_ref())?;
		// Whoever sets the secret knows it and can sign events as Reloop.
		if input.secret.is_some() {
			call.require_privileged("change a webhook signing secret")
				.await?;
		}
		if let Some(url) = &input.url {
			validate::check_destination(
				url,
				UrlPolicy {
					local_development: !state.config.is_production(),
				},
			)?;
		}
		let organization_id = call.organization_id();
		// Never log the body: it can carry the secret and custom auth headers.
		tracing::info!(webhook_id = %webhook_id, organization_id, "Updating webhook");

		let existing = db::get_webhook(&state.db, &webhook_id, organization_id)
			.await
			.map_err(ApiError::internal)?
			.ok_or_else(|| errors::not_found(&webhook_id))?;

		let name = input.description.clone().or_else(|| input.name.clone());
		if let Some(name) = name.as_deref()
			&& name != existing.name
			&& db::name_taken(&state.db, organization_id, name, &webhook_id)
				.await
				.map_err(ApiError::internal)?
		{
			return Err(errors::already_exists());
		}

		let changes = changes(input, name, &state)?;
		let updated = db::update_webhook(&state.db, &webhook_id, organization_id, &changes)
			.await
			.map_err(|error| {
				tracing::error!(error = %error, webhook_id = %webhook_id, "Error updating webhook");
				errors::update_failed(&webhook_id)
			})?;
		if !updated {
			// Deleted between the read and the write.
			return Err(errors::not_found(&webhook_id));
		}
		webhook_response(&state, &webhook_id, organization_id).await
	}
	.await;
	call.respond_audited(StatusCode::OK, "updated", result)
}

/// The validated body as column values (integers already range-checked).
fn changes(
	input: UpdateWebhookBody,
	name: Option<String>,
	state: &AppState,
) -> ApiResult<WebhookChanges> {
	let secret = input
		.secret
		.as_deref()
		.map(|secret| state.secrets.encrypt(secret))
		.transpose()
		.map_err(errors::secret_unavailable)?;
	Ok(WebhookChanges {
		name,
		url: input.url,
		events: input.events,
		secret,
		status: input.status,
		custom_headers: input
			.custom_headers
			.map(|headers| serde_json::to_value(headers).unwrap_or(Value::Null)),
		rate_limit_enabled: input.rate_limit_enabled,
		max_requests_per_minute: input.max_requests_per_minute.map(|n| n as i32),
		max_retries: input.max_retries.map(|n| n as i32),
		retry_backoff_multiplier: input.retry_backoff_multiplier.map(|n| n as i32),
		filtering_options: input.filtering_options.map(Value::Object),
	})
}
