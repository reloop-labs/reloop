//! `POST /v1/smtp-auth` (TS: `routes/kumomta/smtp-auth/smtp-auth.route.ts`).
//! Hidden. Optional body. Per-IP rate-limit buckets are skipped for this path (main.rs).
//!
//! Lightweight AUTH PLAIN check for KumoMTA (SMTP) and the IMAP service. The
//! API key is validated by the `AuthKey` extractor; a 200 means the password
//! is a live Reloop key. When `email` is given, the key's address scope must
//! also allow it: a refusal is a 401 so callers treat it as bad credentials
//! rather than a temporary failure.

use axum::{
	Json,
	extract::State,
	response::{IntoResponse, Response},
};
use reloop_service::{
	ApiError, ApiResult,
	auth::AuthKey,
	scope::{self, js_trim},
};

use super::models::{SmtpAuthBody, SmtpAuthResponse};
use crate::{
	extract::{OptionalJsonBody, field_error, js_len},
	state::AppState,
};

/// `email: t.Optional(t.String({ maxLength: 320 }))`.
const EMAIL_MAX_LENGTH: usize = 320;

/// The 401 for an address outside the key's scope.
fn address_not_allowed(email: &str) -> ApiError {
	ApiError::new(401, "API key is not allowed to use this address")
		.why(format!(
			"The key's address restrictions do not include {email}"
		))
		.fix("Use a key with access to this domain or address")
}

/// SMTP / IMAP AUTH
///
/// Validate an SMTP AUTH PLAIN or IMAP LOGIN password as a Reloop API key, optionally checking the key may use `email`. Used by KumoMTA and the IMAP service.
pub async fn smtp_auth(
	State(state): State<AppState>,
	AuthKey(ctx): AuthKey,
	OptionalJsonBody(body): OptionalJsonBody<SmtpAuthBody>,
) -> ApiResult<Response> {
	let email = body.and_then(|body| body.email);
	if let Some(email) = &email
		&& js_len(email) > EMAIL_MAX_LENGTH
	{
		return Err(ApiError::validation(
			"body",
			vec![field_error(
				"/email",
				format!("Expected string length less or equal to {EMAIL_MAX_LENGTH}"),
			)],
		));
	}
	// `body?.email?.trim()`: an empty result skips the scope check.
	let email = email.as_deref().map(js_trim).filter(|e| !e.is_empty());
	if let Some(email) = email {
		let allowed = match ctx.api_key_id.as_deref().filter(|id| !id.is_empty()) {
			Some(key_id) => scope::load(&state.db, key_id)
				.await
				.map_err(ApiError::internal)?
				.allows_address(email),
			None => false,
		};
		if !allowed {
			return Ok(address_not_allowed(email).into_response());
		}
	}
	Ok(Json(SmtpAuthResponse {
		ok: true,
		organization_id: ctx.organization_id.unwrap_or_default(),
	})
	.into_response())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn refusal_reads_like_typescript() {
		let error = address_not_allowed("a@x.com");
		assert_eq!(error.status, 401);
		assert_eq!(
			error.body.why.as_deref(),
			Some("The key's address restrictions do not include a@x.com")
		);
	}
}
