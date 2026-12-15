//! `POST /v1/imap-auth` (TS: `routes/kumomta/imap-auth/imap-auth.route.ts`).
//! Hidden. Per-IP rate-limit buckets are skipped for this path (main.rs).
//!
//! IMAP / ManageSieve login check for Dovecot (apps/backend/dovecot). The
//! password is a Reloop API key: it must be live, belong to the organization
//! that owns an active mailbox at `email`, and its address scope must
//! include that address. Every refusal is the same 401, so the response does
//! not reveal which mailboxes exist.

use axum::{
	Json,
	extract::State,
	response::{IntoResponse, Response},
};
use reloop_service::{
	ApiError, ApiResult,
	auth::AuthKey,
	scope::{self, normalize_address},
};

use super::{
	db,
	models::{ImapAuthBody, ImapAuthResponse},
};
use crate::{
	extract::{JsonBody, field_error, js_len},
	state::AppState,
};

/// `t.String({ minLength: 3, maxLength: 320 })`.
const EMAIL_MIN_LENGTH: usize = 3;
const EMAIL_MAX_LENGTH: usize = 320;

/// `REFUSED`.
pub fn refused() -> ApiError {
	ApiError::new(401, "API key cannot open this mailbox")
		.why("The mailbox does not exist, is not active, belongs to another organization, or is outside the key's address restrictions")
		.fix("Log in with the mailbox address and an API key from the same organization that has access to it")
}

/// The body schema's length rules.
fn validate(body: &ImapAuthBody) -> ApiResult<()> {
	let len = js_len(&body.email);
	let message = if len < EMAIL_MIN_LENGTH {
		format!("Expected string length greater or equal to {EMAIL_MIN_LENGTH}")
	} else if len > EMAIL_MAX_LENGTH {
		format!("Expected string length less or equal to {EMAIL_MAX_LENGTH}")
	} else {
		return Ok(());
	};
	Err(ApiError::validation(
		"body",
		vec![field_error("/email", message)],
	))
}

/// IMAP AUTH
///
/// Validate an IMAP or ManageSieve login: the password is a Reloop API key that must belong to the organization owning the active mailbox `email` and whose address scope allows it. Used by the Dovecot mail store.
pub async fn imap_auth(
	State(state): State<AppState>,
	AuthKey(ctx): AuthKey,
	JsonBody(body): JsonBody<ImapAuthBody>,
) -> ApiResult<Response> {
	validate(&body)?;
	let email = normalize_address(&body.email);
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let mailbox_id = db::active_org_mailbox_id(&state.db, &email, organization_id)
		.await
		.map_err(ApiError::internal)?;
	let Some(mailbox_id) = mailbox_id else {
		return Ok(refused().into_response());
	};
	let Some(key_id) = ctx.api_key_id.as_deref().filter(|id| !id.is_empty()) else {
		return Ok(refused().into_response());
	};
	let allowed = scope::load(&state.db, key_id)
		.await
		.map_err(ApiError::internal)?
		.allows_address(&email);
	if !allowed {
		return Ok(refused().into_response());
	}
	Ok(Json(ImapAuthResponse {
		ok: true,
		mailbox_id,
	})
	.into_response())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn email_length_rules() {
		let body = |email: &str| ImapAuthBody {
			email: email.into(),
		};
		assert_eq!(validate(&body("ab")).unwrap_err().status, 422);
		assert!(validate(&body("a@b")).is_ok());
		assert_eq!(validate(&body(&"a".repeat(321))).unwrap_err().status, 422);
		assert_eq!(refused().status, 401);
	}
}
