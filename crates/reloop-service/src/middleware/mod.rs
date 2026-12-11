//! Global HTTP middleware matching the plugins every Bun service installs.

pub mod client_ip;
pub mod idempotency;
pub mod rate_limit;
pub mod request_log;
pub mod route_limit;
pub mod secure_headers;
pub mod user_agent;

/// Request path without trailing slashes (`/` for the root).
pub(crate) fn normalized_path(path: &str) -> &str {
	let trimmed = path.trim_end_matches('/');
	if trimmed.is_empty() { "/" } else { trimmed }
}
