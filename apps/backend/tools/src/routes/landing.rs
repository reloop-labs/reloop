//! `/` (banner), `/agent-card.json` (agent discovery) and `/health`.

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

fn now_iso() -> String {
	Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Same fields as the TS route. Redis being down does not make the service
/// unhealthy (limits fail open); an empty disposable catalogue does. Public,
/// so it answers from a 5 s cache shared by concurrent callers.
pub async fn health(State(state): State<AppState>) -> Json<Value> {
	let redis = state.redis.clone();
	let report = state
		.health
		.get_or_run(|| async move {
			let started = Instant::now();
			let redis_ok = matches!(
				tokio::time::timeout(std::time::Duration::from_secs(1), redis.ping()).await,
				Ok(Ok(()))
			);
			let redis_status = if redis_ok { "connected" } else { "unavailable" };
			let (catalogue_size, _) = email_validation::warm_catalogue();
			if catalogue_size == 0 {
				return json!({
					"status": "DISCONNECTED",
					"success": false,
					"version": VERSION,
					"redis": redis_status,
					"error": "Disposable catalogue is empty",
					"timestamp": now_iso(),
				});
			}
			json!({
				"status": "CONNECTED",
				"success": true,
				"version": VERSION,
				"redis": redis_status,
				"catalogueSize": catalogue_size,
				"responseTime": format!("{}ms", started.elapsed().as_millis()),
				"timestamp": now_iso(),
			})
		})
		.await;
	Json(report)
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
		let card: Value = serde_json::from_str(&AGENT_CARD).unwrap();
		assert_eq!(card["version"], VERSION);
		assert_eq!(card["name"], "Tools Service");
	}
}
