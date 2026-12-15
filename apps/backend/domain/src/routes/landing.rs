//! `/` (banner), `/agent-card.json` (agent discovery) and `/health`, ports
//! of `routes/landing/*`. Like the other Rust ports, the banner and card
//! report the build version and `/health` answers from a 5 s cache without
//! the raw error (it names the failed dependency in the log).

use std::{sync::LazyLock, time::Instant};

use axum::{
	extract::State,
	http::header,
	response::{IntoResponse, Json},
};
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};

use crate::state::AppState;

/// This build's version, from `Cargo.toml`. It is also the Docker image tag.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

static LANDING: LazyLock<String> = LazyLock::new(|| {
	// The banner reserves a 10-character field so its box stays aligned.
	let banner = include_str!("../../assets/landing.txt")
		.replace("v{version}", &format!("{:<10}", format!("v{VERSION}")));
	format!("\n{banner}")
});

static AGENT_CARD: LazyLock<String> = LazyLock::new(|| {
	let mut card: Value = serde_json::from_str(include_str!("../../assets/agent-card.json"))
		.expect("assets/agent-card.json is valid JSON");
	card["version"] = Value::from(VERSION);
	card.to_string()
});

/// Bun's header for a string response: `text/plain;charset=utf-8`.
pub async fn landing() -> impl IntoResponse {
	(
		[(header::CONTENT_TYPE, "text/plain;charset=utf-8")],
		LANDING.as_str(),
	)
}

pub async fn agent_card() -> impl IntoResponse {
	(
		[(header::CONTENT_TYPE, "application/json")],
		AGENT_CARD.as_str(),
	)
}

fn now_iso() -> String {
	Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Redis, Postgres and NATS, in the TS order. Public, so it answers from a
/// 5 s cache shared by concurrent callers.
pub async fn health(State(state): State<AppState>) -> Json<Value> {
	let result = state
		.health
		.get_or_run(|| async {
			let started = Instant::now();
			if let Err(error) = state.redis.ping().await {
				tracing::error!(dependency = "redis", error = %format!("{error:#}"), "Health check failed");
				return Err("redis");
			}
			if let Err(error) = reloop_service::db::ping(&state.db).await {
				tracing::error!(dependency = "postgres", error = %format!("{error:#}"), "Health check failed");
				return Err("postgres");
			}
			if let Err(error) = state.bus.ping().await {
				tracing::error!(dependency = "nats", error = %format!("{error:#}"), "Health check failed");
				return Err("nats");
			}
			Ok(started.elapsed())
		})
		.await;
	Json(match result {
		Ok(elapsed) => json!({
			"status": "CONNECTED",
			"success": true,
			"version": VERSION,
			"responseTime": format!("{}ms", elapsed.as_millis()),
			"timestamp": now_iso(),
		}),
		Err(dependency) => json!({
			"status": "DISCONNECTED",
			"success": false,
			"version": VERSION,
			"error": format!("{dependency} is unavailable"),
			"timestamp": now_iso(),
		}),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn banner_and_card_report_the_build_version() {
		assert!(LANDING.contains(&format!("Version: v{VERSION}")));
		let version_line = LANDING.lines().find(|l| l.contains("Version:")).unwrap();
		let border = LANDING.lines().find(|l| l.starts_with('╔')).unwrap();
		assert_eq!(version_line.chars().count(), border.chars().count());
		assert!(LANDING.contains("DOMAIN SERVICE"));
		let card: Value = serde_json::from_str(&AGENT_CARD).unwrap();
		assert_eq!(card["version"], VERSION);
		assert_eq!(card["name"], "Domain Service");
		assert_eq!(card["skills"][1]["path"], "/api/domain/v1/create");
	}

	#[tokio::test]
	async fn the_banner_has_buns_text_content_type() {
		let response = landing().await.into_response();
		assert_eq!(
			response.headers()[header::CONTENT_TYPE],
			"text/plain;charset=utf-8"
		);
	}
}
