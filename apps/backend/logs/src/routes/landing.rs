//! `/` (banner), `/agent-card.json` (agent discovery) and `/health`.

use std::{
	sync::{Arc, LazyLock},
	time::{Duration, Instant},
};

use axum::{
	extract::State,
	http::header,
	response::{IntoResponse, Json},
};
use chrono::Utc;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::{app::AppState, js::iso_utc};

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

/// How long one dependency check answers `/health`.
pub const HEALTH_CACHE_TTL: Duration = Duration::from_secs(5);

/// The outcome of a dependency check: its duration, or the dependency that
/// failed.
pub type HealthOutcome = Result<Duration, &'static str>;

/// The latest result of a check, reused for a while. `/health` is public,
/// so without this every unauthenticated call would ping Postgres, Redis and
/// NATS. The lock is held while a check runs: concurrent callers wait for
/// that one check and share its result instead of starting their own.
pub struct CachedCheck<T> {
	ttl: Duration,
	last: Arc<Mutex<Option<(Instant, T)>>>,
}

impl<T> Clone for CachedCheck<T> {
	fn clone(&self) -> Self {
		Self {
			ttl: self.ttl,
			last: self.last.clone(),
		}
	}
}

impl<T: Clone> CachedCheck<T> {
	pub fn new(ttl: Duration) -> Self {
		Self {
			ttl,
			last: Arc::new(Mutex::new(None)),
		}
	}

	/// The cached result while fresh, else the result of `check`, cached.
	pub async fn get_or_run<F: Future<Output = T>>(&self, check: impl FnOnce() -> F) -> T {
		let mut last = self.last.lock().await;
		if let Some((at, result)) = last.as_ref()
			&& at.elapsed() < self.ttl
		{
			return result.clone();
		}
		let result = check().await;
		*last = Some((Instant::now(), result.clone()));
		result
	}
}

/// Pings every dependency; failures are logged with their detail.
async fn check_dependencies(state: &AppState) -> HealthOutcome {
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
}

/// Public, so a failure names the dependency that is down; the error itself
/// (hosts, credentials in URLs) only goes to the log. Answered from
/// [`CachedCheck`] for [`HEALTH_CACHE_TTL`].
pub async fn health(State(state): State<AppState>) -> Json<Value> {
	let outcome = state.health.get_or_run(|| check_dependencies(&state)).await;
	Json(match outcome {
		Ok(response_time) => json!({
			"status": "CONNECTED",
			"success": true,
			"version": VERSION,
			"responseTime": format!("{}ms", response_time.as_millis()),
			"timestamp": iso_utc(Utc::now()),
		}),
		Err(dependency) => {
			json!({
				"status": "DISCONNECTED",
				"success": false,
				"version": VERSION,
				"error": format!("{dependency} unavailable"),
				"timestamp": iso_utc(Utc::now()),
			})
		}
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test]
	async fn concurrent_health_calls_share_one_check() {
		use std::sync::atomic::{AtomicUsize, Ordering};

		let cache = CachedCheck::new(Duration::from_millis(200));
		let runs = Arc::new(AtomicUsize::new(0));
		let check = || {
			let runs = runs.clone();
			async move {
				runs.fetch_add(1, Ordering::SeqCst);
				// Slow, so the other callers arrive while it is in flight.
				tokio::time::sleep(Duration::from_millis(50)).await;
				7
			}
		};
		let calls = (0..20).map(|_| cache.get_or_run(check));
		let results = futures_util::future::join_all(calls).await;
		assert!(results.iter().all(|&result| result == 7));
		assert_eq!(runs.load(Ordering::SeqCst), 1);

		// Still fresh: no new check.
		assert_eq!(cache.get_or_run(check).await, 7);
		assert_eq!(runs.load(Ordering::SeqCst), 1);
		// Stale: checked again.
		tokio::time::sleep(Duration::from_millis(250)).await;
		cache.get_or_run(check).await;
		assert_eq!(runs.load(Ordering::SeqCst), 2);
	}

	#[test]
	fn banner_and_card_report_the_build_version() {
		assert!(LANDING.contains(&format!("Version: v{VERSION}")));
		let version_line = LANDING.lines().find(|l| l.contains("Version:")).unwrap();
		let border = LANDING.lines().find(|l| l.starts_with('╔')).unwrap();
		assert_eq!(version_line.chars().count(), border.chars().count());
		let card: Value = serde_json::from_str(&AGENT_CARD).unwrap();
		assert_eq!(card["version"], VERSION);
		assert_eq!(card["name"], "Logs Service");
	}
}
