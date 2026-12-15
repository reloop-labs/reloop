//! `POST /internal/mail-events` (`routes/internal/mail-events.route.ts`):
//! mailbox change events from Dovecot (`apps/backend/dovecot/conf/
//! reloop-events.lua`). Authenticated with the internal secret (checked in
//! the handler, constant time, before the body is read), hidden from the
//! OpenAPI document. Always 204 once authenticated: Dovecot does not retry,
//! so a handling failure is logged and mail operations never wait.

use axum::{
	Router,
	body::Bytes,
	extract::{FromRequest, Request, State},
	http::StatusCode,
	response::{IntoResponse, Response},
	routing::post,
};
use reloop_service::{ApiError, ApiResult, auth::timing_safe_eq};

use crate::{
	extract::{field_error, parse_json},
	js::len16,
	mailstore::events::{MailEventBatch, handle_mail_events},
	state::AppState,
};

/// This group's routes, relative to `/api/inbox`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new().route("/internal/mail-events", post(mail_events))
}

/// `secretMatches`: a configured secret, equal in constant time. `expected`
/// is the sanitized secret (`Config::accepted_internal_secret`): `None` when
/// unset or the published default outside development, which TS accepted.
fn secret_matches(expected: Option<&str>, given: Option<&str>) -> bool {
	let Some(expected) = expected.filter(|e| !e.is_empty()) else {
		return false;
	};
	timing_safe_eq(given.unwrap_or(""), expected)
}

/// The body schema's limits (`maxLength`, `maxItems`).
fn validate(batch: &MailEventBatch) -> ApiResult<()> {
	let mut errors = Vec::new();
	if len16(&batch.user) > 320 {
		errors.push(field_error(
			"/user",
			"Expected string length less or equal to 320",
		));
	}
	if batch.events.len() > 1000 {
		errors.push(field_error(
			"/events",
			"Expected array length to be less or equal to 1000",
		));
	}
	let max_len = |errors: &mut Vec<_>, path: String, value: &str, max: usize| {
		if len16(value) > max {
			errors.push(field_error(
				path,
				format!("Expected string length less or equal to {max}"),
			));
		}
	};
	for (i, event) in batch.events.iter().enumerate() {
		max_len(&mut errors, format!("/events/{i}/type"), &event.kind, 64);
		if let Some(mailbox) = &event.mailbox {
			max_len(&mut errors, format!("/events/{i}/mailbox"), mailbox, 512);
		}
		if let Some(message_id) = &event.message_id {
			max_len(
				&mut errors,
				format!("/events/{i}/message_id"),
				message_id,
				1000,
			);
		}
		for (name, list, max_items) in [
			("flags", &event.flags, 64),
			("keywords", &event.keywords, 256),
		] {
			let Some(list) = list else {
				continue;
			};
			if list.len() > max_items {
				errors.push(field_error(
					format!("/events/{i}/{name}"),
					format!("Expected array length to be less or equal to {max_items}"),
				));
			}
			for (j, item) in list.iter().enumerate() {
				max_len(&mut errors, format!("/events/{i}/{name}/{j}"), item, 128);
			}
		}
	}
	if errors.is_empty() {
		Ok(())
	} else {
		Err(ApiError::validation("body", errors))
	}
}

/// The route's own 401 body; `apiErrorsPlugin` stamped `code` and `link` on
/// it, as `ApiError` does.
fn unauthorized() -> ApiError {
	ApiError::new(401, "Unauthorized")
		.why("Missing or invalid internal secret")
		.fix("Send x-internal-secret")
}

/// Mail store events
///
/// Internal endpoint Dovecot posts mailbox changes to (deliveries, flag
/// changes, moves, deletes). Authenticated with the internal secret.
pub async fn mail_events(State(state): State<AppState>, request: Request) -> Response {
	let given = request
		.headers()
		.get("x-internal-secret")
		.and_then(|v| v.to_str().ok())
		.map(str::to_string);
	if !secret_matches(
		state.config.accepted_internal_secret.as_deref(),
		given.as_deref(),
	) {
		return unauthorized().into_response();
	}
	let batch = match Bytes::from_request(request, &state).await {
		Ok(bytes) => parse_json::<MailEventBatch>(&bytes).and_then(|batch| {
			validate(&batch)?;
			Ok(batch)
		}),
		Err(_) => Err(ApiError::malformed_body()),
	};
	let batch = match batch {
		Ok(batch) => batch,
		Err(error) => return error.into_response(),
	};
	if let Err(error) = handle_mail_events(&state, &batch).await {
		// Dovecot does not retry; log and move on so mail operations never wait.
		tracing::error!(error = %error, "inbox: Mail event handling failed");
		tracing::debug!(user = %batch.user, "inbox: Mail event handling failed for this user");
	}
	StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::mailstore::events::MailEvent;

	#[test]
	fn the_401_has_the_stamped_error_shape() {
		let body = serde_json::to_value(unauthorized().body).unwrap();
		assert_eq!(body["code"], "unauthorized");
		assert_eq!(body["link"], "https://reloop.sh/docs/api/errors");
		assert_eq!(body["message"], "Unauthorized");
		assert_eq!(body["why"], "Missing or invalid internal secret");
		assert_eq!(body["fix"], "Send x-internal-secret");
	}

	#[test]
	fn the_secret_must_be_configured_and_equal() {
		assert!(secret_matches(Some("s3cret"), Some("s3cret")));
		assert!(!secret_matches(Some("s3cret"), Some("s3cre")));
		assert!(!secret_matches(Some("s3cret"), None));
		assert!(!secret_matches(Some(""), Some("")));
	}

	#[test]
	fn a_disabled_secret_refuses_everything() {
		// The published default is dropped outside explicit development
		// (`sanitize_internal_secret`), leaving no accepted secret.
		let default = crate::config::DEFAULT_INTERNAL_SECRET;
		assert!(!secret_matches(None, Some(default)));
		assert!(!secret_matches(None, Some("")));
		assert!(!secret_matches(None, None));
		if !reloop_service::config::is_explicit_development() {
			assert_eq!(
				reloop_service::config::sanitize_internal_secret(Some(default.into())),
				None
			);
		}
	}

	fn event(kind: &str) -> MailEvent {
		MailEvent {
			kind: kind.into(),
			mailbox: None,
			uid: None,
			uid_validity: None,
			message_id: None,
			flags: None,
			keywords: None,
		}
	}

	#[test]
	fn limits_follow_the_body_schema() {
		let ok = MailEventBatch {
			user: "a@x.com".into(),
			events: vec![event("message_new")],
		};
		assert!(validate(&ok).is_ok());

		let mut long_type = ok.clone();
		long_type.events[0].kind = "x".repeat(65);
		let error = validate(&long_type).unwrap_err();
		assert_eq!(error.status.as_u16(), 422);

		let mut many_flags = ok.clone();
		many_flags.events[0].flags = Some(vec!["\\Seen".into(); 65]);
		assert!(validate(&many_flags).is_err());

		let mut many_keywords = ok.clone();
		many_keywords.events[0].keywords = Some(vec!["k".into(); 256]);
		assert!(validate(&many_keywords).is_ok());

		let mut long_user = ok;
		long_user.user = "u".repeat(321);
		assert!(validate(&long_user).is_err());
	}
}
