//! Helmet-style response headers, a port of `secureHeadersPlugin` (api profile).

use axum::{
	extract::Request,
	http::{HeaderName, HeaderValue},
	middleware::Next,
	response::Response,
};

use super::normalized_path;
use crate::config::is_production;

const HSTS: &str = "max-age=63072000; includeSubDomains; preload";
const REFERRER: &str = "strict-origin-when-cross-origin";
const PERMISSIONS: &str = "camera=(), microphone=(), geolocation=(), payment=(), usb=()";
const CSP_API: &str = "default-src 'none'; frame-ancestors 'none'";
/// Lets the Scalar / Swagger UIs load their CDN assets. Still no framing.
const CSP_DOCS: &str = "default-src 'self'; base-uri 'self'; frame-ancestors 'none'; object-src 'none'; img-src 'self' data: blob: https:; style-src 'self' 'unsafe-inline' https://fonts.googleapis.com https://cdn.jsdelivr.net https://unpkg.com; font-src 'self' data: https://fonts.gstatic.com https://cdn.jsdelivr.net https://unpkg.com; script-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net https://unpkg.com; connect-src 'self' https://cdn.jsdelivr.net https://unpkg.com; worker-src 'self' blob:";

/// OpenAPI HTML UIs get the docs CSP; the JSON specs stay strict.
fn is_docs_ui_path(path: &str) -> bool {
	!path.ends_with("/openapi/json")
		&& !path.ends_with("/swagger/json")
		&& (path.ends_with("/openapi") || path.ends_with("/swagger"))
}

pub async fn secure_headers(request: Request, next: Next) -> Response {
	let docs = is_docs_ui_path(normalized_path(request.uri().path()));
	let mut response = next.run(request).await;
	let headers = response.headers_mut();
	let mut set = |name: &'static str, value: &'static str| {
		headers.insert(
			HeaderName::from_static(name),
			HeaderValue::from_static(value),
		);
	};
	set("x-content-type-options", "nosniff");
	set("x-frame-options", "DENY");
	set("referrer-policy", REFERRER);
	set("permissions-policy", PERMISSIONS);
	set(
		"content-security-policy",
		if docs { CSP_DOCS } else { CSP_API },
	);
	if is_production() {
		set("strict-transport-security", HSTS);
	}
	response
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn docs_paths() {
		assert!(is_docs_ui_path("/api/upload/openapi"));
		assert!(!is_docs_ui_path("/api/upload/openapi/json"));
		assert!(!is_docs_ui_path("/api/upload/v1/upload"));
	}
}
