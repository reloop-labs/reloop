//! `POST /v1/sign-test-event` and `POST /v1/send-test-event`.
//!
//! Neither stores anything or writes the audit log (as in TS). Both are
//! limited to privileged callers ([`crate::privileged`]), because they produce
//! requests the customer's endpoint would accept as correctly signed.

pub mod body;
pub mod deliver;
pub mod models;
pub mod queries;
pub mod send_test_event;
pub mod sign;
pub mod sign_test_event;

use axum::{Router, extract::DefaultBodyLimit, routing::post};
use chrono::Utc;
use reloop_service::{ApiError, ApiResult, auth::AuthContext};
use serde_json::{Map, Value};

use crate::{errors, state::AppState};

/// Mounted under `/v1` by the app's route table.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/sign-test-event", post(sign_test_event::sign_test_event))
		.route("/send-test-event", post(send_test_event::send_test_event))
		.layer(DefaultBodyLimit::max(body::MAX_BODY_BYTES))
}

/// The caller's organization. `Auth` guarantees one; this only guards
/// against a context without it.
pub fn organization_of(ctx: &AuthContext) -> ApiResult<&str> {
	ctx.organization_id
		.as_deref()
		.ok_or_else(ApiError::unauthenticated)
}

/// Loads the organization's live webhook, decrypts its secret (fail closed)
/// and signs a test event for it.
pub async fn load_and_sign(
	state: &AppState,
	organization_id: &str,
	webhook_id: &str,
	event: &str,
	payload: Map<String, Value>,
) -> ApiResult<sign::SignedTestEvent> {
	tracing::info!(
		webhook_id,
		event,
		organization_id,
		"Signing test webhook event"
	);
	let row = queries::find_test_webhook(&state.db, webhook_id, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::not_found(&errors::truncate(webhook_id, 100)))?;
	let secret = state
		.secrets
		.decrypt(&row.secret)
		.map_err(errors::secret_unavailable)?;
	Ok(sign::sign_test_event(sign::TestEventInput {
		url: &row.url,
		secret: &secret,
		custom_headers: row.custom_headers.as_ref(),
		event,
		payload,
		event_id: sign::new_test_event_id(),
		now: Utc::now(),
	}))
}
