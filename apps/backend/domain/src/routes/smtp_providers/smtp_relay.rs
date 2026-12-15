//! `POST /v1/smtp-relay` (TS: `routes/kumomta/smtp-relay/*`).
//! Hidden. No auth macro: `internal_secret::assert_internal_secret` only.
//!
//! KumoMTA's queue/egress hooks only know the provider id (no org context),
//! so this endpoint trusts the internal secret alone. Ownership was checked
//! when the id was attached to the message (the org-scoped dkim-key lookup).

use axum::{Json, extract::State, http::HeaderMap};
use reloop_service::{ApiError, ApiResult};

use super::{
	db,
	models::{SmtpRelayBody, SmtpRelayResponse},
	provider::{decrypt_smtp_password, resolve_smtp_host},
};
use crate::{errors::smtp_provider as errors, extract::JsonBody, internal_secret, state::AppState};

/// `getSmtpRelayController`.
async fn get_smtp_relay_config(
	state: &AppState,
	provider_id: &str,
) -> ApiResult<SmtpRelayResponse> {
	let Some(provider) = db::find_by_id(&state.db, provider_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::not_found(provider_id));
	};

	// Re-vet on every (cached) lookup so DNS changes can't retarget the
	// relay at internal hosts; KumoMTA connects to `addr`, not the name.
	let target = resolve_smtp_host(&state.config, &provider.host).await?;

	let password = decrypt_smtp_password(&state.secrets, provider.password_enc.as_deref())?;

	Ok(SmtpRelayResponse {
		addr: if target.family() == 6 {
			format!("[{}]", target.pinned_ip)
		} else {
			target.pinned_ip.to_string()
		},
		host: provider.host,
		port: provider.port,
		security: provider.security,
		username: provider.username,
		password,
	})
}

/// Get SMTP relay config
///
/// Internal endpoint for KumoMTA to fetch a bring-your-own SMTP relay (host, vetted IP, credentials).
pub async fn get_smtp_relay(
	State(state): State<AppState>,
	headers: HeaderMap,
	JsonBody(body): JsonBody<SmtpRelayBody>,
) -> ApiResult<Json<SmtpRelayResponse>> {
	internal_secret::assert_internal_secret(
		internal_secret::header(&headers),
		state.config.configured_internal_secret.as_deref(),
	)?;
	get_smtp_relay_config(&state, &body.provider_id)
		.await
		.map(Json)
}
