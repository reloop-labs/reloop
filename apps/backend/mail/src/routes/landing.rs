//! `/` (banner), `/agent-card.json` (agent discovery) and `/health`
//! (`routes/landing/landing.index.ts`).

use std::{sync::LazyLock, time::Instant};

use axum::{
	extract::State,
	http::header,
	response::{IntoResponse, Json},
};
use serde_json::{Value, json};

use crate::{js::now_iso, state::AppState};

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

pub async fn landing() -> &'static str {
	&LANDING
}

pub async fn agent_card() -> impl IntoResponse {
	(
		[(header::CONTENT_TYPE, "application/json")],
		AGENT_CARD.as_str(),
	)
}

/// Redis, then Postgres, like the TS. Public, so it answers from a 5 s
/// cache shared by concurrent callers, and a failure only names the
/// dependency that is down (details go to the log).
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
			"error": format!("{dependency} unavailable"),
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
		assert!(LANDING.starts_with("\n╔"));
		assert!(LANDING.ends_with("Made with ❤️ for developers\n\n"));
		let card: Value = serde_json::from_str(&AGENT_CARD).unwrap();
		assert_eq!(card["version"], VERSION);
		assert_eq!(card["name"], "Mailing Service");
		assert_eq!(card["skills"][1]["path"], "/api/mail/v1/send");
	}
}
