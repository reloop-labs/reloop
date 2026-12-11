//! Relay endpoints used by `reloop webhooks listen` and the dashboard
//! tester, under `/v1/listen`. Hidden from the OpenAPI document, as in TS.

pub mod results;
pub mod sessions;
pub mod stream;

#[cfg(test)]
mod http_tests;

use axum::{
	Router,
	extract::DefaultBodyLimit,
	routing::{get, post},
};

use crate::state::AppState;

/// A listen result is a status, a truncated body and a short error.
const RESULT_BODY_LIMIT: usize = 256 * 1024;

/// Mounted under `/v1` by the app's route table.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/listen/stream", get(stream::listen_stream))
		.route(
			"/listen/sessions/{session_id}/results",
			post(results::report_result).layer(DefaultBodyLimit::max(RESULT_BODY_LIMIT)),
		)
		.route("/listen/sessions", get(sessions::list_sessions))
}
