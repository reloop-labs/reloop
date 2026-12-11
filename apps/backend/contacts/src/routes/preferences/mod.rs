//! The public preference center and unsubscribe endpoints (`/v1/preferences`).
//! Paths are relative to where `routes::router` mounts this module (at
//! `/v1/preferences`).
//!
//! Every endpoint but `/generate` is public: a signed preferences token
//! (`reloop_service::unsubscribe`, byte-compatible with the TS tokens) is
//! the credential. All of them are hidden from the OpenAPI document, as in
//! the TS service (`hide: true`), so they carry no `#[utoipa::path]` and
//! [`PreferencesApi`] is empty.

pub mod db;
pub mod generate;
pub mod get_data;
pub mod one_click;
pub mod unsubscribe;
pub mod update;

use axum::{
	Router,
	body::Bytes,
	routing::{get, post},
};
use reloop_service::{
	ApiError,
	unsubscribe::{PreferencesToken, VerifyOptions, verify_preferences_token},
};
use serde::{Serialize, de::DeserializeOwned};
use utoipa::OpenApi;

use crate::state::AppState;

pub fn router() -> Router<AppState> {
	Router::new()
		.route("/generate", get(generate::generate_token))
		.route("/data", get(get_data::get_preferences_data))
		.route("/update", post(update::update_preference))
		.route("/unsubscribe", post(unsubscribe::unsubscribe))
		.route("/unsubscribe-all", post(unsubscribe::unsubscribe_all))
		.route("/one-click/{token}", post(one_click::one_click_unsubscribe))
}

/// No public operations: every preferences route is hidden.
#[derive(OpenApi)]
#[openapi()]
pub struct PreferencesApi;

/// `AuthErrors.unauthorized("Invalid or expired preferences token")`.
pub(crate) fn invalid_token() -> ApiError {
	ApiError::new(401, "Unauthorized")
		.why("Invalid or expired preferences token")
		.fix("Please provide valid credentials")
}

/// `ContactErrors.databaseError`.
pub(crate) fn database(error: impl std::fmt::Display) -> ApiError {
	tracing::error!(error = %error, "preferences database error");
	ApiError::new(500, "Database operation failed")
		.why("An internal error occurred. Our team has been notified.")
		.fix("Please try again later or contact support if the issue persists.")
}

/// Verifies a token for reading or changing preferences (never expired).
pub(crate) fn verify(state: &AppState, token: &str) -> Result<PreferencesToken, ApiError> {
	verify_preferences_token(
		token,
		&state.config.preferences_secret,
		VerifyOptions::default(),
	)
	.ok_or_else(invalid_token)
}

/// A JSON body into `T`; 400 when it is not JSON, 422 with a JSON-pointer
/// path when it does not match.
pub(crate) fn parse_body<T: DeserializeOwned>(body: &Bytes) -> Result<T, ApiError> {
	let mut de = serde_json::Deserializer::from_slice(body);
	serde_path_to_error::deserialize(&mut de).map_err(|error| {
		if error.inner().is_syntax() || error.inner().is_eof() {
			return ApiError::malformed_body();
		}
		let path = error.path().to_string();
		ApiError::validation(
			"body",
			vec![reloop_service::error::ApiFieldError {
				path: if path == "." {
					String::new()
				} else {
					format!("/{}", path.replace('.', "/"))
				},
				message: error.inner().to_string(),
			}],
		)
	})
}

/// `ContactLifecyclePayload` for `contact.updated` / `contact.unsubscribed`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LifecyclePayload<'a> {
	pub organization_id: &'a str,
	pub contact_id: &'a str,
	pub email: &'a str,
	pub first_name: Option<&'a str>,
	pub last_name: Option<&'a str>,
	pub status: &'static str,
}

/// `unsubscribeMainList`: the contact's top-level status to `unsubscribed`
/// (only from `subscribed`; a block is never downgraded), then the
/// lifecycle events. Channel enrollments are not touched. Returns whether
/// the contact exists.
pub(crate) async fn unsubscribe_main_list(
	state: &AppState,
	token: &PreferencesToken,
) -> Result<bool, ApiError> {
	let result = db::unsubscribe_main(&state.db, &token.organization_id, &token.contact_id)
		.await
		.map_err(database)?;
	let Some(changed) = result else {
		return Ok(false);
	};
	if let Some(contact) = changed {
		let payload = LifecyclePayload {
			organization_id: &token.organization_id,
			contact_id: &contact.id,
			email: &contact.email,
			first_name: contact.first_name.as_deref(),
			last_name: contact.last_name.as_deref(),
			status: "unsubscribed",
		};
		for subject in ["contact.updated", "contact.unsubscribed"] {
			if let Err(error) = state.bus.publish(subject, &payload).await {
				tracing::error!(subject, contact_id = contact.id, error = %format!("{error:#}"), "Failed to publish contact event");
			}
		}
	}
	Ok(true)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[derive(Debug, serde::Deserialize)]
	struct Body {
		#[allow(dead_code)]
		token: String,
	}

	#[test]
	fn body_errors() {
		assert_eq!(
			parse_body::<Body>(&Bytes::from_static(b"{"))
				.unwrap_err()
				.status
				.as_u16(),
			400
		);
		let error = parse_body::<Body>(&Bytes::from_static(b"{}")).unwrap_err();
		assert_eq!(error.status.as_u16(), 422);
		let error = parse_body::<Body>(&Bytes::from_static(br#"{"token":1}"#)).unwrap_err();
		assert_eq!(error.body.errors.unwrap()[0].path, "/token");
	}

	#[test]
	fn lifecycle_payload_matches_the_typescript() {
		let payload = LifecyclePayload {
			organization_id: "o",
			contact_id: "c",
			email: "a@b.c",
			first_name: None,
			last_name: Some("L"),
			status: "unsubscribed",
		};
		assert_eq!(
			serde_json::to_string(&payload).unwrap(),
			r#"{"organizationId":"o","contactId":"c","email":"a@b.c","firstName":null,"lastName":"L","status":"unsubscribed"}"#
		);
	}
}
