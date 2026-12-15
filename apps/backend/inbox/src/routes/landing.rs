//! `/` (banner) and `/health` (`routes/landing/{landing,health}.route.ts`).
//! Both public and hidden from the OpenAPI document, as in TS. The TS inbox
//! service has no `/agent-card.json` route (its banner links one); none is
//! added here.

use std::{sync::LazyLock, time::Instant};

use axum::{extract::State, response::Json};
use chrono::Utc;
use serde_json::{Value, json};

use crate::{models::iso, state::AppState};

/// This build's version, from `Cargo.toml`. It is also the Docker image tag.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

static LANDING: LazyLock<String> = LazyLock::new(|| {
	// The banner reserves a 10-character field so its box stays aligned.
	let banner = include_str!("../../assets/landing.txt")
		.replace("v{version}", &format!("{:<10}", format!("v{VERSION}")));
	format!("\n{banner}")
});

pub async fn landing() -> &'static str {
	&LANDING
}

/// Public, so it answers from a 5 s cache shared by concurrent callers, and
/// a failure only names the dependency that is down (details go to the log;
/// TS returned the raw error message).
pub async fn health(State(state): State<AppState>) -> Json<Value> {
	let result = state
		.health
		.get_or_run(|| async {
			let started = Instant::now();
			let checks = async {
				state.redis.ping().await.map_err(|e| ("redis", e))?;
				reloop_service::db::ping(&state.db)
					.await
					.map_err(|e| ("postgres", e))?;
				state.bus.ping().await.map_err(|e| ("nats", e))
			};
			match checks.await {
				Ok(()) => Ok(started.elapsed()),
				Err((dependency, error)) => {
					tracing::error!(dependency, error = %format!("{error:#}"), "Health check failed");
					Err(dependency)
				}
			}
		})
		.await;
	Json(match result {
		Ok(elapsed) => json!({
			"status": "CONNECTED",
			"success": true,
			"version": VERSION,
			"responseTime": format!("{}ms", elapsed.as_millis()),
			"timestamp": iso(&Utc::now()),
		}),
		Err(dependency) => json!({
			"status": "DISCONNECTED",
			"success": false,
			"version": VERSION,
			"error": format!("{dependency} unavailable"),
			"timestamp": iso(&Utc::now()),
		}),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn banner_reports_the_build_version_and_stays_aligned() {
		assert!(LANDING.starts_with("\n╔"));
		assert!(LANDING.ends_with("Made with ❤️ for developers\n\n"));
		assert!(LANDING.contains(&format!("Version: v{VERSION}")));
		let version_line = LANDING.lines().find(|l| l.contains("Version:")).unwrap();
		let border = LANDING.lines().find(|l| l.starts_with('╔')).unwrap();
		assert_eq!(version_line.chars().count(), border.chars().count());
	}
}
