//! HTTP handlers, one file per endpoint. The route table is in `app.rs`.
//!
//! Every endpoint authenticates with [`FullAccess`] (`auth` + `fullAccess`
//! in the TS). Each handler:
//! 1. parses and validates its input (`validate.rs`; 422 on schema errors);
//! 2. loads what it works on, scoped to the caller's organization (404);
//! 3. calls `db.rs` or the engine, mapping failures to the TS errors;
//! 4. answers through [`Call::respond`] or [`Call::respond_audited`].

pub mod automation;
pub mod event;
pub mod landing;

use axum::{
	Json,
	http::StatusCode,
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, ApiResult, audit::AuditResource};
use serde::Serialize;
use serde_json::Value;

use crate::{
	access::FullAccess,
	audit::{self, AuditEntry, Outcome, RequestInfo},
	state::AppState,
};

/// One request: its caller and what the audit entry needs.
pub struct Call<'a> {
	state: &'a AppState,
	access: &'a FullAccess,
	request: RequestInfo,
	/// The parsed JSON body, recorded (redacted) in the audit entry.
	body: Option<Value>,
}

impl<'a> Call<'a> {
	pub fn new(state: &'a AppState, access: &'a FullAccess, request: RequestInfo) -> Self {
		Self {
			state,
			access,
			request,
			body: None,
		}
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

	/// The response for a read (200).
	pub fn respond<T: Serialize>(self, result: ApiResult<T>) -> Response {
		self.build(None, StatusCode::OK, result)
	}

	/// The response for a change, publishing an audit entry for `action`
	/// (`created`, `updated`, ...) whether it succeeded or not.
	pub fn respond_audited<T: Serialize>(
		self,
		resource: &'static AuditResource,
		action: &'static str,
		status: StatusCode,
		result: ApiResult<T>,
	) -> Response {
		self.build(Some((resource, action)), status, result)
	}

	fn build<T: Serialize>(
		self,
		audit: Option<(&'static AuditResource, &'static str)>,
		status: StatusCode,
		result: ApiResult<T>,
	) -> Response {
		match result {
			Ok(value) => {
				if let Some((resource, action)) = audit {
					let json = serde_json::to_value(&value).unwrap_or(Value::Null);
					self.audit(resource, action, status, status, Outcome::Success(json));
				}
				(status, Json(value)).into_response()
			}
			Err(error) => {
				if let Some((resource, action)) = audit {
					self.audit(
						resource,
						action,
						status,
						error.status,
						Outcome::Failure(&error.body),
					);
				}
				error.into_response()
			}
		}
	}

	fn audit(
		&self,
		resource: &'static AuditResource,
		action: &'static str,
		success: StatusCode,
		status: StatusCode,
		outcome: Outcome,
	) {
		audit::publish(
			&self.state.bus,
			&AuditEntry {
				resource,
				action,
				success_status: success.as_u16(),
				status: status.as_u16(),
				outcome,
				ctx: &self.access.0,
				request: &self.request,
				request_body: self.body.as_ref(),
				environment: self.state.config.environment(),
			},
		);
	}
}

/// A database failure, logged and answered with a generic 500.
pub fn internal(error: impl std::fmt::Display) -> ApiError {
	ApiError::internal(error)
}

/// A handler's query string, or a 422 when it can't be read at all.
pub fn query<T>(
	query: Result<axum::extract::Query<T>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<T> {
	query
		.map(|q| q.0)
		.map_err(|_| ApiError::validation("query", Vec::new()))
}
