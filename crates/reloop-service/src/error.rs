//! The one error shape every Reloop API service returns (see
//! `@reloop/auth/middleware/api-errors`).

use axum::{
	Json,
	http::StatusCode,
	response::{IntoResponse, Response},
};
use serde::Serialize;
use utoipa::ToSchema;

pub const API_ERRORS_DOCS_URL: &str = "https://reloop.sh/docs/api/errors";

/// Stable `code` per HTTP status. Documented at /docs/api/errors.
pub fn api_error_code(status: u16) -> &'static str {
	match status {
		400 => "bad_request",
		401 => "unauthorized",
		402 => "payment_required",
		403 => "forbidden",
		404 => "not_found",
		405 => "method_not_allowed",
		409 => "conflict",
		410 => "gone",
		413 => "payload_too_large",
		415 => "unsupported_media_type",
		422 => "validation_error",
		429 => "rate_limited",
		500 => "internal_error",
		502 => "bad_gateway",
		503 => "service_unavailable",
		504 => "gateway_timeout",
		s if s >= 500 => "internal_error",
		_ => "bad_request",
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ApiFieldError {
	pub path: String,
	pub message: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ApiErrorBody {
	pub code: String,
	pub message: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub why: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub fix: Option<String>,
	pub link: String,
	/// Per-field problems, on validation errors only.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub errors: Option<Vec<ApiFieldError>>,
	/// Seconds until a retry may succeed, on per-route rate limits only (the
	/// TypeScript services return it in the body as well as `retry-after`).
	#[serde(rename = "retryAfter", skip_serializing_if = "Option::is_none")]
	pub retry_after: Option<i64>,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{status}: {}", body.message)]
pub struct ApiError {
	pub status: StatusCode,
	pub body: Box<ApiErrorBody>,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
	pub fn new(status: u16, message: impl Into<String>) -> Self {
		let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
		Self {
			status,
			body: Box::new(ApiErrorBody {
				code: api_error_code(status.as_u16()).to_string(),
				message: message.into(),
				why: None,
				fix: None,
				link: API_ERRORS_DOCS_URL.to_string(),
				errors: None,
				retry_after: None,
			}),
		}
	}

	/// Replaces the status-derived `code` with a more specific one, such as
	/// `idempotency_key_reused`.
	pub fn code(mut self, code: impl Into<String>) -> Self {
		self.body.code = code.into();
		self
	}

	pub fn why(mut self, why: impl Into<String>) -> Self {
		self.body.why = Some(why.into());
		self
	}

	pub fn fix(mut self, fix: impl Into<String>) -> Self {
		self.body.fix = Some(fix.into());
		self
	}

	pub fn link(mut self, link: impl Into<String>) -> Self {
		self.body.link = link.into();
		self
	}

	pub fn errors(mut self, errors: Vec<ApiFieldError>) -> Self {
		self.body.errors = Some(errors);
		self
	}

	pub fn retry_after(mut self, seconds: i64) -> Self {
		self.body.retry_after = Some(seconds);
		self
	}

	/// The 401 every auth guard returns.
	pub fn unauthenticated() -> Self {
		Self::new(401, "Authentication required")
			.why("The request has no valid API key, OAuth token or session.")
			.fix("Send your API key as `x-api-key: rl_...` or `Authorization: Bearer rl_...`. Create one at https://reloop.sh/dashboard/api-keys.")
	}

	pub fn route_not_found(method: &str, path: &str) -> Self {
		Self::new(404, "Not found")
			.why(format!("No endpoint matches {method} {path}."))
			.fix(
				"Check the method and path against the OpenAPI document at https://reloop.sh/openapi.json.",
			)
	}

	pub fn malformed_body() -> Self {
		Self::new(400, "Malformed request body")
			.why("The request body could not be parsed.")
			.fix("Send valid JSON with `Content-Type: application/json`.")
	}

	/// 422 for request data that does not match the endpoint schema.
	pub fn validation(on: &str, errors: Vec<ApiFieldError>) -> Self {
		Self::new(422, "Invalid request")
			.why(format!("The {on} did not match the schema for this endpoint."))
			.fix("Fix the fields listed in `errors` and retry. Schemas are in the OpenAPI document at https://reloop.sh/openapi.json.")
			.errors(errors)
	}

	/// An unexpected failure. Its details are logged, never returned, since
	/// they may expose internals such as SQL.
	pub fn internal(error: impl std::fmt::Display) -> Self {
		tracing::error!(error = %error, "Unhandled API error");
		Self::new(500, "Internal server error")
			.why("Something went wrong on our side.")
			.fix("Retry the request. If it keeps failing, contact support@reloop.sh.")
	}
}

impl From<anyhow::Error> for ApiError {
	fn from(error: anyhow::Error) -> Self {
		Self::internal(format!("{error:#}"))
	}
}

impl IntoResponse for ApiError {
	fn into_response(self) -> Response {
		(self.status, Json(*self.body)).into_response()
	}
}
