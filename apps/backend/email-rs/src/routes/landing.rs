//! `/` (banner), `/agent-card.json` (agent discovery) and `/health`.

use std::{sync::LazyLock, time::Instant};

use axum::{
	extract::State,
	http::{StatusCode, header},
	response::{IntoResponse, Json},
};
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};

use crate::app::AppState;

/// This build's version, from `Cargo.toml`. It is also the Docker image tag.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

static LANDING: LazyLock<String> = LazyLock::new(|| {
	// The banner reserves a 10-character field so its box stays aligned.
	include_str!("../../assets/landing.txt")
		.replace("v{version}", &format!("{:<10}", format!("v{VERSION}")))
});

static AGENT_CARD: LazyLock<String> = LazyLock::new(|| {
	let mut card: Value = serde_json::from_str(include_str!("../../assets/agent-card.json"))
		.expect("assets/agent-card.json is valid JSON");
	card["version"] = Value::from(VERSION);
	card.to_string()
});

pub async fn landing() -> &'static str {
	&LANDING
}

pub async fn agent_card() -> impl IntoResponse {
	(
		[(header::CONTENT_TYPE, "application/json")],
		AGENT_CARD.as_str(),
	)
}

/// The outcome of one health check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthOutcome {
	/// Subscribed and NATS answers; the check took this many milliseconds.
	Connected(u64),
	/// Not every subject is subscribed yet: mail is being dropped.
	NotReady,
	/// NATS does not answer.
	Disconnected,
}

async fn check(state: &AppState) -> HealthOutcome {
	if !state.readiness.is_ready() {
		return HealthOutcome::NotReady;
	}
	let started = Instant::now();
	match state.bus.ping().await {
		Ok(()) => HealthOutcome::Connected(started.elapsed().as_millis() as u64),
		Err(error) => {
			tracing::error!(error = format!("{error:#}"), "Health check failed");
			HealthOutcome::Disconnected
		}
	}
}

/// The status code and body for an outcome. Errors are never echoed: this
/// endpoint is public.
pub fn response(outcome: HealthOutcome) -> (StatusCode, Value) {
	let timestamp = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
	match outcome {
		HealthOutcome::Connected(ms) => (
			StatusCode::OK,
			json!({
				"status": "CONNECTED",
				"success": true,
				"version": VERSION,
				"responseTime": format!("{ms}ms"),
				"timestamp": timestamp,
			}),
		),
		HealthOutcome::NotReady => (
			StatusCode::SERVICE_UNAVAILABLE,
			json!({ "status": "NOT_READY", "success": false, "version": VERSION, "timestamp": timestamp }),
		),
		HealthOutcome::Disconnected => (
			StatusCode::SERVICE_UNAVAILABLE,
			json!({ "status": "DISCONNECTED", "success": false, "version": VERSION, "timestamp": timestamp }),
		),
	}
}

/// 503 until every subject is subscribed, and while NATS is unreachable:
/// a worker that is up but unsubscribed silently drops OTPs. Answered from
/// a short cache, so the public endpoint cannot be used to hammer NATS.
pub async fn health(State(state): State<AppState>) -> impl IntoResponse {
	let outcome = state.health.get_or_run(|| check(&state)).await;
	let (status, body) = response(outcome);
	(status, Json(body))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn health_is_503_until_subscribed_and_hides_errors() {
		let (status, body) = response(HealthOutcome::NotReady);
		assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
		assert_eq!(body["status"], "NOT_READY");
		let (status, body) = response(HealthOutcome::Disconnected);
		assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
		assert!(body.get("error").is_none());
		let (status, body) = response(HealthOutcome::Connected(3));
		assert_eq!(status, StatusCode::OK);
		assert_eq!(body["responseTime"], "3ms");
	}

	#[test]
	fn banner_and_card_report_the_build_version() {
		assert!(LANDING.contains(&format!("Version: v{VERSION}")));
		let version_line = LANDING.lines().find(|l| l.contains("Version:")).unwrap();
		let border = LANDING.lines().find(|l| l.starts_with('╔')).unwrap();
		assert_eq!(version_line.chars().count(), border.chars().count());
		let card: Value = serde_json::from_str(&AGENT_CARD).unwrap();
		assert_eq!(card["version"], VERSION);
		assert_eq!(card["name"], "Email Service");
	}
}
