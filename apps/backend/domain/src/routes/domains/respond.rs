//! The domain routes' audit entry can record a different value than the
//! response body: create (and undelete) answered the controller's raw
//! value, and the hook recorded it as is (see [`super::raw`]); update and
//! delete record their response body. These wrap `audit::respond_audited*`
//! with that pair.

use axum::{http::StatusCode, response::Response};
use reloop_service::{ApiError, ApiResult, auth::AuthContext, middleware::route_limit::RouteLimit};
use serde::Serialize;
use serde_json::Value;

use crate::{
	audit::{self, AuditSpec, AuditedBody, RequestInfo},
	state::AppState,
};

/// What a handler produced: the response body and what the audit hook saw.
#[derive(Debug)]
pub struct Audited<T> {
	pub body: T,
	pub raw: Value,
}

impl<T: Serialize> Audited<T> {
	fn into_parts(self) -> ApiResult<AuditedBody> {
		let body = serde_json::to_value(&self.body).map_err(ApiError::internal)?;
		Ok((body, Some(self.raw)))
	}
}

/// `rateLimit: true` + `afterResponse: auditLogHook(..)`: counts the request
/// against `limit`, answers 429 instead of running `handler` when over it,
/// audits whatever is answered and sets the limit's headers.
#[allow(clippy::too_many_arguments)]
pub async fn limited<T: Serialize>(
	state: &AppState,
	ctx: &AuthContext,
	request: &RequestInfo,
	request_body: Option<&Value>,
	spec: &AuditSpec,
	success: StatusCode,
	limit: &RouteLimit,
	handler: impl Future<Output = ApiResult<Audited<T>>>,
) -> Response {
	audit::respond_audited_limited(
		state,
		ctx,
		request,
		request_body,
		spec,
		success,
		limit,
		async { handler.await.and_then(Audited::into_parts) },
	)
	.await
}
