//! One log event per request, like evlog's Elysia plugin. Landing pages and
//! health probes are skipped.

use std::time::Instant;

use axum::{extract::Request, middleware::Next, response::Response};

fn is_excluded(path: &str) -> bool {
	let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
	path == "/"
		|| path.ends_with("/health")
		|| (segments.len() <= 2 && segments.first() == Some(&"api"))
}

pub async fn request_log(request: Request, next: Next) -> Response {
	let method = request.method().clone();
	let path = request.uri().path().to_string();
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
}
