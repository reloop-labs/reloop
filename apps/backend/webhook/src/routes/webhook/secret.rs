//! `GET /v1/{webhook_id}/secret` (reveal) and
//! `POST /v1/{webhook_id}/rotate-secret`: the only routes that return a
//! stored or new plaintext secret. Privileged callers only; responses are
//! `Cache-Control: no-store`, and the audit entry redacts the secret.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{Call, generate_webhook_secret};
use crate::{
	audit::RequestInfo, db, errors, models::WebhookSecretResponse, state::AppState, validate,
};

/// Reveal webhook signing secret
///
/// Returns the plaintext signing secret. Only organization owners and admins, or API keys without address restrictions, may call it. Get, list and update return the secret masked.
#[utoipa::path(
	get,
	path = "/v1/{webhook_id}/secret",
	tag = "Webhooks",
	operation_id = "getApiWebhookV1ByWebhook_idSecret",
	params(("webhook_id" = String, Path, description = "Webhook ID")),
	responses(
		(status = 200, body = WebhookSecretResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn reveal_secret(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(webhook_id): Path<String>,
	request: RequestInfo,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	call.no_store();
	let result: ApiResult<WebhookSecretResponse> = async {
		validate::path_id("webhook_id", &webhook_id)?;
		call.require_privileged("reveal a webhook signing secret")
			.await?;
		let stored = db::stored_secret(&state.db, &webhook_id, call.organization_id())
			.await
			.map_err(ApiError::internal)?
			.ok_or_else(|| errors::not_found(&webhook_id))?;
		// Fails closed: a missing key or tampered row is a 500, never the
		// ciphertext passed off as the secret.
		let secret = state
			.secrets
			.decrypt(&stored)
			.map_err(errors::secret_unavailable)?;
		Ok(WebhookSecretResponse {
			id: webhook_id.clone(),
			secret,
		})
	}
	.await;
	call.respond_audited(StatusCode::OK, "secret_revealed", result)
}

/// Rotate webhook signing secret
///
/// Replaces the signing secret with a new server-generated one and returns it once. The old secret stops working immediately. Only organization owners and admins, or API keys without address restrictions, may call it.
#[utoipa::path(
	post,
	path = "/v1/{webhook_id}/rotate-secret",
	tag = "Webhooks",
	operation_id = "postApiWebhookV1ByWebhook_idRotate-secret",
	params(("webhook_id" = String, Path, description = "Webhook ID")),
	responses(
		(status = 200, body = WebhookSecretResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn rotate_secret(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(webhook_id): Path<String>,
	request: RequestInfo,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	call.no_store();
	let result: ApiResult<WebhookSecretResponse> = async {
		validate::path_id("webhook_id", &webhook_id)?;
		call.require_privileged("rotate a webhook signing secret")
			.await?;
		let secret = generate_webhook_secret();
		let encrypted = state
			.secrets
			.encrypt(&secret)
			.map_err(errors::secret_unavailable)?;
		let organization_id = call.organization_id();
		let rotated = db::replace_secret(&state.db, &webhook_id, organization_id, &encrypted)
			.await
			.map_err(ApiError::internal)?;
		if !rotated {
			return Err(errors::not_found(&webhook_id));
		}
		tracing::info!(webhook_id = %webhook_id, organization_id, "Rotated webhook secret");
		Ok(WebhookSecretResponse {
			id: webhook_id.clone(),
			secret,
		})
	}
	.await;
	call.respond_audited(StatusCode::OK, "secret_rotated", result)
}
