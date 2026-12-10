//! This service's errors. Each is an `ApiError`
//! with a fixed message and a `why` / `fix`; clients match on the messages,
//! so keep them stable.

use reloop_service::ApiError;

pub fn log_not_found(log_id: &str) -> ApiError {
	ApiError::new(404, "Log not found")
		.why(format!("No log entry with ID \"{log_id}\" was found."))
		.fix("Verify the log ID and ensure you have permission to access it.")
}

pub fn email_log_not_found(email_log_id: &str) -> ApiError {
	ApiError::new(404, "Email log not found")
		.why(format!(
			"No email log with ID \"{email_log_id}\" exists for your organization."
		))
		.fix("Verify the email log ID and ensure it belongs to your active organization.")
}

/// `GET /v1/ws` without `Upgrade: websocket`.
pub fn upgrade_required() -> ApiError {
	ApiError::new(426, "Upgrade required")
		.why("This endpoint only accepts WebSocket connections, but the request had no `Upgrade: websocket` header.")
		.fix("Connect with a WebSocket client, and make sure any proxy in front of the logs service forwards the Upgrade and Connection headers.")
}

/// The onboarding handoff's 400 / 401 / 403 bodies. The TypeScript route
/// returned these bodies with a status, and `apiErrorsPlugin` added `code`
/// and `link`, which is exactly an `ApiError`.
pub fn onboarding_no_email() -> ApiError {
	ApiError::new(400, "No email on your account")
		.why("Your signed-in user has no email address.")
		.fix("Update your profile email, then try again.")
}

pub fn onboarding_invalid_api_key() -> ApiError {
	ApiError::new(401, "Invalid API key")
		.why("That API key is missing, disabled, expired, or malformed.")
		.fix("Use the key generated during onboarding.")
}

pub fn onboarding_foreign_api_key() -> ApiError {
	ApiError::new(403, "API key does not belong to your account")
		.why("You are not a member of the workspace that owns this API key.")
		.fix("Use the API key generated for a workspace you belong to.")
}

/// 403 for a restricted API key on an endpoint that covers the whole
/// organization (see `scope.rs`).
pub fn restricted_api_key(what: &str) -> ApiError {
	ApiError::new(403, "API key is restricted")
		.why(format!(
			"This API key is limited to specific sending domains or addresses, and {what} covers the whole organization."
		))
		.fix("Use an API key without domain or address restrictions, or sign in to the dashboard.")
}

/// 422 for `page × limit` past [`crate::routes::logs::MAX_OFFSET_ROWS`].
pub fn page_too_deep(max_rows: i64) -> ApiError {
	ApiError::new(422, "Page is too deep")
		.why(format!(
			"Offset pagination is limited to the first {max_rows} results (page × limit)."
		))
		.fix("Page with `cursor` instead: pass each response's `nextCursor` as `cursor` to get the next page. See https://reloop.sh/docs/api/pagination.")
}

/// 429 when the organization or client already has the most live sockets.
pub fn too_many_sockets(limit: usize, per: &str) -> ApiError {
	ApiError::new(429, "Too many live connections")
		.why(format!(
			"At most {limit} live WebSocket connections are allowed per {per}, and that many are open."
		))
		.fix("Close unused dashboard tabs or WebSocket clients, then reconnect.")
}

/// 403 for a cookie-authenticated upgrade from a page on another origin.
pub fn websocket_origin_not_allowed() -> ApiError {
	ApiError::new(403, "Origin not allowed")
		.why("Session-authenticated WebSocket connections must come from the dashboard's origin.")
		.fix("Connect from the dashboard, or authenticate the WebSocket with an API key instead of a session cookie.")
}
