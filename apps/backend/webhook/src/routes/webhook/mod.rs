//! Webhook management: `/v1/*` plus `/deliveries/{id}/retry`. Every route
//! uses `Auth` (session, API key or OAuth with an active organization).
//!
//! Handlers follow the same steps through [`Call`]:
//! 1. validate path, query and body (`validate.rs`);
//! 2. for privileged actions, [`Call::require_privileged`] (403);
//! 3. call `db` / the bus;
//! 4. [`Call::respond`] or [`Call::respond_audited`], which publishes the
//!    `log.created` entry for changes whether they succeeded or not.

pub mod create;
pub mod delete;
pub mod deliveries;
pub mod get;
pub mod list;
pub mod retry;
pub mod secret;
pub mod trigger;
pub mod update;

use axum::{
	Json,
	http::{HeaderValue, StatusCode, header},
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, ApiResult, auth::AuthContext};
use serde::Serialize;
use serde_json::Value;

use crate::{
	audit::{self, AuditEntry, Outcome, RequestInfo, WEBHOOK},
	db, errors, privileged,
	state::AppState,
};

/// One request: its caller and what the audit entry needs.
pub struct Call<'a> {
	pub state: &'a AppState,
	pub ctx: &'a AuthContext,
	request: RequestInfo,
	/// The parsed JSON body, recorded (redacted) in the audit entry.
	body: Option<Value>,
	/// `Cache-Control: no-store` on the response (plaintext secrets).
	no_store: bool,
}

impl<'a> Call<'a> {
	pub fn new(state: &'a AppState, ctx: &'a AuthContext, request: RequestInfo) -> Self {
		Self {
			state,
			ctx,
			request,
			body: None,
			no_store: false,
		}
	}

	/// `Auth` guarantees an organization.
	pub fn organization_id(&self) -> &'a str {
		self.ctx.organization_id.as_deref().unwrap_or_default()
	}

	pub fn no_store(&mut self) {
		self.no_store = true;
	}

	/// The request body as JSON. Malformed JSON is a 400; a body that is not
	/// JSON (another content type, or none) is `None` and fails validation.
	pub fn json_body(&mut self, bytes: &[u8]) -> ApiResult<Option<Value>> {
		let declared_json = match self.request.content_type.as_deref() {
			Some(content_type) => content_type.to_ascii_lowercase().contains("json"),
			None => !bytes.is_empty(),
		};
		if !declared_json || bytes.is_empty() {
			return Ok(None);
		}
		let value: Value = serde_json::from_slice(bytes).map_err(|_| ApiError::malformed_body())?;
		self.body = Some(value.clone());
		Ok(Some(value))
	}

	/// 403 unless owner/admin, unrestricted key or internal. `action`
	/// completes "can …".
	pub async fn require_privileged(&self, action: &str) -> ApiResult<()> {
		privileged::require_privileged(self.ctx, &self.state.db, action).await
	}

	pub fn respond<T: Serialize>(self, success: StatusCode, result: ApiResult<T>) -> Response {
		self.build(success, None, result)
	}

	pub fn respond_audited<T: Serialize>(
		self,
		success: StatusCode,
		action: &'static str,
		result: ApiResult<T>,
	) -> Response {
		self.build(success, Some(action), result)
	}

	fn build<T: Serialize>(
		self,
		success: StatusCode,
		action: Option<&'static str>,
		result: ApiResult<T>,
	) -> Response {
		let mut response = match result {
			Ok(value) => {
				if let Some(action) = action {
					let json = serde_json::to_value(&value).unwrap_or(Value::Null);
					self.audit(action, success, success, Outcome::Success(json));
				}
				(success, Json(value)).into_response()
			}
			Err(error) => {
				if let Some(action) = action {
					self.audit(action, success, error.status, Outcome::Failure(&error.body));
				}
				error.into_response()
			}
		};
		if self.no_store {
			response
				.headers_mut()
				.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
		}
		response
	}

	fn audit(&self, action: &str, success: StatusCode, status: StatusCode, outcome: Outcome) {
		audit::publish(
			&self.state.bus,
			&AuditEntry {
				resource: &WEBHOOK,
				action,
				success_status: success.as_u16(),
				status: status.as_u16(),
				outcome,
				ctx: self.ctx,
				request: &self.request,
				request_body: self.body.as_ref(),
				environment: self.state.config.environment(),
			},
		);
	}
}

/// The response body of a live webhook, secret masked.
pub async fn webhook_response(
	state: &AppState,
	webhook_id: &str,
	organization_id: &str,
) -> ApiResult<crate::models::WebhookResponse> {
	let row = db::get_webhook(&state.db, webhook_id, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::not_found(webhook_id))?;
	let mut events = db::load_events(&state.db, std::slice::from_ref(&row.id))
		.await
		.map_err(ApiError::internal)?;
	let events = events.remove(&row.id).unwrap_or_default();
	Ok(crate::models::WebhookResponse::masked(row, events))
}

/// `whsec_` + 32 random bytes, hex (`generateWebhookSecret`).
pub fn generate_webhook_secret() -> String {
	// `rand::random` draws from the thread-local CSPRNG (OS-seeded ChaCha).
	format!("whsec_{}", hex::encode(rand::random::<[u8; 32]>()))
}

#[cfg(test)]
mod tests {
	#[test]
	fn generated_secrets_are_long_and_unique() {
		let a = super::generate_webhook_secret();
		let b = super::generate_webhook_secret();
		assert!(a.starts_with("whsec_"));
		assert_eq!(a.len(), 6 + 64);
		assert_ne!(a, b);
	}
}
