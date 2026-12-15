//! `POST /v1/mailboxes/create` (routes/mailbox/create-mailbox).

use std::sync::LazyLock;

use axum::{Json, extract::State};
use regex::Regex;
use reloop_service::{ApiError, ApiResult, auth::Auth, bus::events, scope::js_trim};

use super::{
	db, errors,
	models::{CreateMailboxBody, CreateMailboxResponse, MailboxEvent},
};
use crate::{
	extract::JsonBody,
	inbox_quota,
	js::len16,
	scope::{assert_address_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// RFC 5321/5322 unquoted local-part (dot-atom), max 64 chars.
static EMAIL_LOCAL_PART: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"^[a-zA-Z0-9!#$%&'*+/=?^_`{|}~-]+(?:\.[a-zA-Z0-9!#$%&'*+/=?^_`{|}~-]+)*$").unwrap()
});

/// `assertValidMailboxEmail`: the trimmed address is `local@<domain>` with a
/// valid dot-atom local part. Lengths count UTF-16 units, as in JS.
pub fn assert_valid_mailbox_email(email: &str, domain_name: &str) -> ApiResult<()> {
	let trimmed = js_trim(email);
	if len16(trimmed) > 254 {
		return Err(errors::invalid_email(
			"Email address exceeds the maximum length of 254 characters",
			"Use a shorter local part",
		));
	}

	let at = match trimmed.rfind('@') {
		Some(at) if at > 0 && at != trimmed.len() - 1 => at,
		_ => {
			return Err(errors::invalid_email(
				"Email must be in the form local@domain",
				"Provide a valid mailbox email address",
			));
		}
	};

	let local_part = &trimmed[..at];
	let domain_part = &trimmed[at + 1..];

	if domain_part.to_lowercase() != domain_name.to_lowercase() {
		return Err(errors::invalid_email(
			format!("Email domain {domain_part} does not match selected domain {domain_name}"),
			"Use the selected domain for the mailbox email",
		));
	}

	let local_len = len16(local_part);
	if !(1..=64).contains(&local_len) {
		return Err(errors::invalid_email(
			"Email local part must be between 1 and 64 characters",
			"Use a local part that is 1–64 characters long",
		));
	}

	if local_part.chars().any(char::is_whitespace)
		|| local_part.starts_with('.')
		|| local_part.ends_with('.')
		|| local_part.contains("..")
		|| !EMAIL_LOCAL_PART.is_match(local_part)
	{
		return Err(errors::invalid_email(
			format!("Local part \"{local_part}\" is not a valid email local part"),
			"Use letters, numbers, and allowed symbols; dots can't start, end, or repeat",
		));
	}
	Ok(())
}

/// Create Mailbox
///
/// Register a new email mailbox for the active organization under a verified domain
#[utoipa::path(
	post,
	path = "/v1/mailboxes/create",
	tag = "Mailboxes",
	operation_id = "postApiInboxV1MailboxesCreate",
	request_body = CreateMailboxBody,
	responses(
		(status = 200, description = "Response for status 200", body = CreateMailboxResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 402, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn create_mailbox(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	JsonBody(body): JsonBody<CreateMailboxBody>,
) -> ApiResult<Json<CreateMailboxResponse>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_address_allowed(&scope, &body.email)?;

	let Some(domain) = db::find_domain(&state.db, &body.domain_id, &organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::domain_not_found(&body.domain_id));
	};

	if !domain.is_sending_email_enabled || !domain.is_receiving_email_enabled {
		let mut missing = Vec::new();
		if !domain.is_sending_email_enabled {
			missing.push("sending");
		}
		if !domain.is_receiving_email_enabled {
			missing.push("receiving");
		}
		return Err(errors::domain_not_ready(&domain.domain, &missing));
	}

	assert_valid_mailbox_email(&body.email, &domain.domain)?;

	// The address as sent (not trimmed), as the TS controller used it.
	let email = body.email;
	if db::email_taken(&state.db, &email)
		.await
		.map_err(ApiError::internal)?
	{
		return Err(errors::mailbox_exists(&email));
	}

	// `quota || "5 GB"`: an empty quota takes the default too.
	let quota = body
		.quota
		.filter(|quota| !quota.is_empty())
		.unwrap_or_else(|| "5 GB".to_string());

	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	inbox_quota::assert_inbox_quota(&mut tx, &organization_id).await?;
	let inserted = db::insert_mailbox(
		&mut tx,
		&organization_id,
		&body.domain_id,
		&email,
		&quota,
		body.display_name.as_deref(),
	)
	.await
	.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;

	let Some(id) = inserted else {
		return Err(errors::create_failed());
	};

	state
		.bus
		.publish(
			events::MAILBOX_CREATED,
			&MailboxEvent {
				mailbox_id: &id,
				organization_id: &organization_id,
				email: &email,
			},
		)
		.await
		.map_err(ApiError::internal)?;

	tracing::info!(mailbox_id = %id, organization_id = %organization_id, "[MAILBOX] Created mailbox");
	Ok(Json(CreateMailboxResponse {
		id,
		email,
		status: "active".to_string(),
	}))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn why(email: &str, domain: &str) -> String {
		let error = assert_valid_mailbox_email(email, domain).unwrap_err();
		assert_eq!(error.status.as_u16(), 400);
		assert_eq!(error.body.message, "Invalid email address");
		error.body.why.unwrap()
	}

	#[test]
	fn accepts_dot_atom_local_parts_on_the_selected_domain() {
		for email in [
			"agent@acme.test",
			"first.last@ACME.test",
			"a+b_c-d!#$%&'*/=?^`{|}~@acme.test",
			"  padded@acme.test  ",
		] {
			assert!(
				assert_valid_mailbox_email(email, "acme.test").is_ok(),
				"{email}"
			);
		}
	}

	#[test]
	fn rejects_with_the_ts_reasons() {
		assert_eq!(
			why(&format!("{}@acme.test", "a".repeat(250)), "acme.test"),
			"Email address exceeds the maximum length of 254 characters"
		);
		for email in ["@acme.test", "agent@", "agent"] {
			assert_eq!(
				why(email, "acme.test"),
				"Email must be in the form local@domain"
			);
		}
		assert_eq!(
			why("agent@other.test", "acme.test"),
			"Email domain other.test does not match selected domain acme.test"
		);
		assert_eq!(
			why(&format!("{}@acme.test", "a".repeat(65)), "acme.test"),
			"Email local part must be between 1 and 64 characters"
		);
		for local in [".a", "a.", "a..b", "a b", "a\"b", "ä"] {
			assert_eq!(
				why(&format!("{local}@acme.test"), "acme.test"),
				format!("Local part \"{local}\" is not a valid email local part")
			);
		}
		// The last `@` splits, so a second one lands in the local part.
		assert_eq!(
			why("a@b@acme.test", "acme.test"),
			"Local part \"a@b\" is not a valid email local part"
		);
	}
}
