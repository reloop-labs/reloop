//! `POST /v1/store-raw` (TS: `routes/kumomta/store-raw/*`).
//! Hidden. `authKeyInternal`.
//!
//! Persist the final SMTP MIME for an email log (post tracking / DKIM).
//! Called by KumoMTA after the message is fully prepared for egress.

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::AuthKeyInternal};

use super::{
	db,
	models::{OkResponse, StoreRawBody},
};
use crate::{
	extract::{JsonBody, js_len},
	shared::rows::now,
	state::AppState,
};

fn raw_message_required() -> ApiError {
	ApiError::new(400, "Raw message is required")
		.why("store-raw was called without a rawMessage body.")
		.fix("Send the full MIME payload in rawMessage.")
}

fn email_log_not_found(email_log_id: &str) -> ApiError {
	ApiError::new(404, "Email log not found")
		.why(format!(
			"No email log {email_log_id} exists for this organization."
		))
		.fix("Ensure log-incoming (or mail inject) created the log first.")
}

/// Store Raw SMTP Message
///
/// Persist the final on-the-wire MIME for an email log after KumoMTA preparation.
pub async fn store_raw(
	State(state): State<AppState>,
	AuthKeyInternal(ctx): AuthKeyInternal,
	JsonBody(body): JsonBody<StoreRawBody>,
) -> ApiResult<Json<OkResponse>> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	store_raw_controller(
		&state,
		&body.email_log_id,
		&body.raw_message,
		organization_id,
	)
	.await
	.map(Json)
}

/// `storeRawController`.
pub async fn store_raw_controller(
	state: &AppState,
	email_log_id: &str,
	raw_message: &str,
	organization_id: &str,
) -> ApiResult<OkResponse> {
	if raw_message.is_empty() {
		return Err(raw_message_required());
	}
	// `rawMessage.length`: UTF-16 code units, as the TS stored it.
	let size = js_len(raw_message) as i64;
	let updated = db::store_raw_message(
		&state.db,
		email_log_id,
		organization_id,
		raw_message,
		size,
		now(),
	)
	.await
	.map_err(ApiError::internal)?;
	if updated.is_none() {
		tracing::warn!("[STORE-RAW] Email log not found: {email_log_id} (org {organization_id})");
		return Err(email_log_not_found(email_log_id));
	}
	tracing::info!("[STORE-RAW] Saved raw message for {email_log_id} ({size} bytes)");
	Ok(OkResponse { ok: true })
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn errors_read_like_typescript() {
		assert_eq!(raw_message_required().status, 400);
		let e = email_log_not_found("eml_1");
		assert_eq!(e.status, 404);
		assert_eq!(
			e.body.why.as_deref(),
			Some("No email log eml_1 exists for this organization.")
		);
	}
}
