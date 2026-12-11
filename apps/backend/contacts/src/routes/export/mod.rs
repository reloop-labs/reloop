//! Contact exports: the streamed CSV, the emailed export, its status and
//! its download. Paths are relative to where `routes::router` mounts this
//! module; like every contact route they are served both unversioned and
//! under `/v1` (mount [`router`] at both).

pub mod download;
pub mod email;
pub mod errors;
pub mod status;
pub mod stream;

use axum::{
	Router,
	http::{HeaderName, HeaderValue},
	response::{IntoResponse, Response},
	routing::{get, post},
};
use reloop_service::{
	ApiError,
	auth::AuthContext,
	cache::Redis,
	middleware::route_limit::{RouteLimit, check_route_limit},
};
use sqlx::PgPool;
use utoipa::OpenApi;

use crate::state::AppState;

pub fn router() -> Router<AppState> {
	Router::new()
		.route("/export", get(stream::export_contacts))
		.route("/export/email", post(email::email_export))
		.route("/export/download", get(download::download_export))
		.route("/exports/{export_id}", get(status::export_status))
}

/// The `/v1` paths for the service's OpenAPI document (the unversioned
/// copies are hidden, like the TS `legacyContactPaths`).
#[derive(OpenApi)]
#[openapi(
	paths(
		stream::export_contacts,
		email::email_export,
		status::export_status,
		download::download_export,
	),
	components(schemas(
		email::ExportEmailResponse,
		status::ExportJobResponse,
		crate::export::record::JobStatus,
		crate::export::query::ContactStatus,
		crate::export::query::ExportFilter,
	))
)]
pub struct ExportApi;

/// Rate-limit headers to add to a successful response.
pub(crate) type LimitHeaders = Vec<(&'static str, String)>;

/// Counts one request in `rate-limit:mgmt:<namespace>:<id>` (the TS
/// `rateLimitPlugin`: the organization for authenticated routes, else the
/// client IP). The error response already carries the headers.
pub(crate) async fn route_limit(
	redis: &Redis,
	limit: &RouteLimit,
	id: Option<&str>,
) -> Result<LimitHeaders, Response> {
	let Some(id) = id else {
		return Ok(Vec::new());
	};
	let key = format!("rate-limit:mgmt:{}:{id}", limit.namespace);
	let outcome = check_route_limit(redis, &key, limit).await;
	let headers = outcome.headers(limit);
	if outcome.limited {
		return Err(with_headers(outcome.error(limit).into_response(), &headers));
	}
	Ok(headers)
}

pub(crate) fn with_headers(mut response: Response, headers: &[(&'static str, String)]) -> Response {
	for (name, value) in headers {
		if let Ok(value) = HeaderValue::from_str(value) {
			response
				.headers_mut()
				.insert(HeaderName::from_static(name), value);
		}
	}
	response
}

pub(crate) fn fail(error: ApiError, headers: &[(&'static str, String)]) -> Response {
	with_headers(error.into_response(), headers)
}

/// Restricted API keys may not export the whole audience (403).
pub(crate) async fn is_restricted(db: &PgPool, ctx: &AuthContext) -> Result<bool, ApiError> {
	reloop_service::scope::for_caller(db, ctx)
		.await
		.map(|scope| scope.is_restricted())
		.map_err(errors::database)
}

/// `Number.toLocaleString("en-US")` for integers: `200,000`.
pub(crate) fn thousands(n: i64) -> String {
	let digits = n.unsigned_abs().to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
	if n < 0 {
		out.push('-');
	}
	for (i, ch) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(ch);
	}
	out
}

/// `contacts_<YYYY-MM-DD>.csv` as an attachment.
pub(crate) fn content_disposition() -> String {
	format!(
		"attachment; filename=\"{}\"",
		crate::export::job::file_name()
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn thousands_matches_to_locale_string() {
		assert_eq!(thousands(0), "0");
		assert_eq!(thousands(999), "999");
		assert_eq!(thousands(1000), "1,000");
		assert_eq!(thousands(200_000), "200,000");
		assert_eq!(thousands(1_234_567), "1,234,567");
	}

	#[test]
	fn openapi_lists_the_export_paths() {
		let spec = ExportApi::openapi();
		let paths: Vec<&String> = spec.paths.paths.keys().collect();
		for path in [
			"/v1/export",
			"/v1/export/email",
			"/v1/exports/{export_id}",
			"/v1/export/download",
		] {
			assert!(
				paths.iter().any(|p| *p == path),
				"{path} missing from {paths:?}"
			);
		}
		let email = &spec.paths.paths["/v1/export/email"];
		let op = email.post.as_ref().unwrap();
		assert_eq!(op.summary.as_deref(), Some("Email Contacts Export"));
		assert!(
			op.description
				.as_deref()
				.unwrap_or_default()
				.contains("202")
		);
	}
}
