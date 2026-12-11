//! `POST /v1/listen/sessions/:sessionId/results`: the CLI reports what its
//! local endpoint answered, and the result is published on the subject the
//! sender is waiting on.

use axum::{
	Json,
	body::Bytes,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};
use reloop_webhook_delivery::constants::WEBHOOK_RESPONSE_BODY_MAX_CHARS;
use serde::Serialize;

use crate::{
	errors,
	listen::{
		ListenResultMessage, ListenSession, is_valid_delivery_id, is_valid_session_id,
		relay_unavailable, result_subject, store::ListenStore, truncate_utf16,
	},
	routes::test_events::{body, organization_of},
	state::AppState,
};

/// The CLI's error text is kept to this many characters.
pub const RESULT_ERROR_MAX_CHARS: usize = 1024;

#[derive(Debug, Serialize)]
pub struct ReceivedResponse {
	pub received: bool,
}

/// The reported result, validated and trimmed to what the sender keeps.
pub fn checked_result(mut result: ListenResultMessage) -> ApiResult<ListenResultMessage> {
	if !is_valid_delivery_id(&result.delivery_id) {
		return Err(body::invalid("/deliveryId", "not a listen delivery id"));
	}
	result.body = result
		.body
		.map(|b| truncate_utf16(&b, WEBHOOK_RESPONSE_BODY_MAX_CHARS).to_string());
	result.error = result
		.error
		.map(|e| truncate_utf16(&e, RESULT_ERROR_MAX_CHARS).to_string());
	Ok(result)
}

/// Only the caller that opened the session may report for it: any other
/// member of the organization could otherwise forge what the sender sees.
pub fn not_session_owner() -> ApiError {
	ApiError::new(403, "Not allowed")
		.why(
			"Only the `reloop webhooks listen` session that received the event can report its result.",
		)
		.fix("Report results with the same credentials that opened the stream.")
}

pub fn authorize(
	session: &ListenSession,
	organization_id: &str,
	user_id: &str,
	api_key_id: Option<&str>,
) -> ApiResult<()> {
	if session.is_owned_by(organization_id, user_id, api_key_id) {
		Ok(())
	} else {
		Err(not_session_owner())
	}
}

pub async fn report_result(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(session_id): Path<String>,
	raw: Bytes,
) -> ApiResult<Json<ReceivedResponse>> {
	let organization_id = organization_of(&ctx)?;
	let result = checked_result(body::parse::<ListenResultMessage>(&raw)?)?;
	let offline = || errors::listener_offline(&errors::truncate(&session_id, 100));
	if !is_valid_session_id(&session_id) {
		return Err(offline());
	}
	let session = ListenStore::new(state.redis.clone())
		.get(&session_id, organization_id)
		.await
		.map_err(|e| ApiError::internal(format!("{e:#}")))?
		.ok_or_else(offline)?;
	authorize(
		&session,
		organization_id,
		&ctx.user_id,
		ctx.api_key_id.as_deref(),
	)?;
	state
		.bus
		.publish(&result_subject(&session_id, &result.delivery_id), &result)
		.await
		.map_err(relay_unavailable)?;
	Ok(Json(ReceivedResponse { received: true }))
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::listen::now_iso;

	fn result(delivery_id: &str) -> ListenResultMessage {
		serde_json::from_value(json!({
			"deliveryId": delivery_id,
			"status": 200,
			"body": "x".repeat(10_000),
			"durationMs": 5,
			"error": "e".repeat(5_000),
		}))
		.unwrap()
	}

	#[test]
	fn delivery_ids_are_validated_and_text_is_capped() {
		let ok = checked_result(result("wltd_abc123")).unwrap();
		assert_eq!(ok.body.unwrap().len(), WEBHOOK_RESPONSE_BODY_MAX_CHARS);
		assert_eq!(ok.error.unwrap().len(), RESULT_ERROR_MAX_CHARS);
		for bad in ["wltd_*", "wltd_>", "wltd_a.result.x", "", "wls_abc"] {
			let err = checked_result(result(bad)).unwrap_err();
			assert_eq!(err.status, 422, "{bad}");
			assert_eq!(err.body.errors.unwrap()[0].path, "/deliveryId");
		}
	}

	#[test]
	fn only_the_session_owner_may_report() {
		let session = ListenSession {
			session_id: "wls_abc".into(),
			organization_id: "org_1".into(),
			user_id: "user_1".into(),
			forward_to: None,
			client: None,
			connected_at: now_iso(),
			api_key_id: Some(Some("key_1".into())),
		};
		assert!(authorize(&session, "org_1", "user_1", Some("key_1")).is_ok());
		let err = authorize(&session, "org_1", "user_2", Some("key_1")).unwrap_err();
		assert_eq!(err.status, 403);
		assert_eq!(
			authorize(&session, "org_1", "user_1", Some("key_2"))
				.unwrap_err()
				.status,
			403
		);
	}
}
