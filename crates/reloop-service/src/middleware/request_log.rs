//! One log event per request, like evlog's Elysia plugin. Landing pages and
//! health probes are skipped. Long path segments are redacted, because some
//! routes carry signed tokens in the path (one-click unsubscribe, preference
//! links) and logs must never hold a working credential.

use std::time::Instant;

use axum::{extract::Request, middleware::Next, response::Response};

fn is_excluded(path: &str) -> bool {
	let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
	path == "/"
		|| path.ends_with("/health")
		|| (segments.len() <= 2 && segments.first() == Some(&"api"))
}

/// Resource ids (`con_…`, `wh_…`) stay well under this; signed tokens do not.
const MAX_LOGGED_SEGMENT: usize = 64;

fn loggable_path(path: &str) -> String {
	path.split('/')
		.map(|segment| {
			if segment.len() > MAX_LOGGED_SEGMENT {
				"[redacted]"
			} else {
				segment
			}
		})
		.collect::<Vec<_>>()
		.join("/")
}

pub async fn request_log(request: Request, next: Next) -> Response {
	let method = request.method().clone();
	let path = loggable_path(request.uri().path());
	let started = Instant::now();
	let response = next.run(request).await;
	if !is_excluded(&path) {
		let status = response.status().as_u16();
		let duration_ms = started.elapsed().as_millis() as u64;
		if status >= 500 {
			tracing::error!(method = %method, path, status, duration_ms, "request");
		} else if status >= 400 {
			tracing::warn!(method = %method, path, status, duration_ms, "request");
		} else {
			tracing::info!(method = %method, path, status, duration_ms, "request");
		}
	}
	response
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn exclusions() {
		assert!(is_excluded("/"));
		assert!(is_excluded("/api/upload"));
		assert!(is_excluded("/api/upload/"));
		assert!(is_excluded("/api/upload/health"));
		assert!(!is_excluded("/api/upload/v1/upload"));
	}

	#[test]
	fn redacts_tokens_but_keeps_ids() {
		let token = format!("{}.{}", "a".repeat(80), "b".repeat(43));
		assert_eq!(
			loggable_path(&format!("/api/contacts/v1/preferences/one-click/{token}")),
			"/api/contacts/v1/preferences/one-click/[redacted]"
		);
		let id = "/api/contacts/v1/con_ckx7a9b2c3d4e5f6g7h8i9j0k1";
		assert_eq!(loggable_path(id), id);
	}
}
