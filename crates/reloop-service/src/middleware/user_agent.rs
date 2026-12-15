//! Rejects API requests without a User-Agent, a port of
//! `requireUserAgentPlugin`. Install with `Router::route_layer` so, like the
//! Elysia hook, it only runs for matched routes.

use axum::{
	extract::Request,
	middleware::Next,
	response::{IntoResponse, Response},
};

use super::normalized_path;
use crate::{auth::keys::header, error::ApiError};

const EXCLUDED_SUFFIXES: &[&str] = &[
	"/health",
	"/openapi",
	"/openapi/json",
	"/swagger",
	"/agent-card.json",
	// Polar's webhook deliveries (credits); the signature is the credential.
	"/v1/webhooks/polar",
	// Caddy's on-demand TLS ask (domain) may omit the User-Agent.
	"/caddy/ask",
];

/// RFC 8058 one-click unsubscribe POSTs come from mailbox providers, which
/// need not send a User-Agent. The signed token in the path is the
/// credential; rejecting them would silently drop unsubscribes.
const EXCLUDED_SEGMENTS: &[&str] = &["/preferences/one-click/"];

fn is_excluded(path: &str) -> bool {
	path == "/"
		|| EXCLUDED_SUFFIXES
			.iter()
			.any(|suffix| path.ends_with(suffix))
		|| EXCLUDED_SEGMENTS
			.iter()
			.any(|segment| path.contains(segment))
}

pub async fn require_user_agent(request: Request, next: Next) -> Response {
	let path = normalized_path(request.uri().path());
	let has_ua = header(request.headers(), "user-agent").is_some_and(|ua| !ua.trim().is_empty());
	if has_ua || is_excluded(path) {
		return next.run(request).await;
	}
	ApiError::new(400, "User-Agent header is required")
		.why("All API requests must include a non-empty User-Agent header so traffic can be attributed and abuse can be reduced.")
		.fix("Send a User-Agent header identifying your client, e.g. MyApp/1.0 or the official Reloop SDK user agent.")
		.into_response()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn exclusions() {
		assert!(is_excluded("/"));
		assert!(is_excluded("/api/upload/health"));
		assert!(is_excluded("/api/upload/agent-card.json"));
		assert!(!is_excluded("/api/upload/v1/upload"));
		assert!(is_excluded("/api/domain/v1/caddy/ask"));
		assert!(is_excluded("/api/credits/v1/webhooks/polar"));
		assert!(is_excluded(
			"/api/contacts/v1/preferences/one-click/abc.def"
		));
		assert!(!is_excluded("/api/contacts/v1/preferences/update"));
	}
}
