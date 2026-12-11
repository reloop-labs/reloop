//! Hourly sweep of emailed export files (`export-cleanup.cron.ts`). Files
//! are kept one day past the 7-day link, then deleted; without this the CSV
//! (the organization's audience) stayed in S3 forever. An S3 lifecycle rule
//! on `exports/` (expire after 8 days, abort incomplete multipart uploads
//! after 1 day) is the recommended backstop in production.

use tokio::task::JoinHandle;

use super::{record, storage, token};
use crate::state::AppState;

pub const RETENTION_MS: i64 = token::LINK_TTL_MS + 24 * 60 * 60 * 1000;
const LOCK_KEY: &str = "export:cleanup:lock";
/// Outlives a run and expires before the next, so one replica runs it.
const LOCK_TTL_SECONDS: u64 = 50 * 60;
/// Every hour on the hour (`Patterns.everyHours(1)`).
pub const PATTERN: &str = "0 * * * *";

pub async fn run(state: &AppState) -> anyhow::Result<()> {
	let cache = record::cache(&state.redis);
	if !record::acquire_lock(&cache, LOCK_KEY, LOCK_TTL_SECONDS).await {
		return Ok(());
	}
	let cutoff = chrono::Utc::now() - chrono::Duration::milliseconds(RETENTION_MS);
	let deleted = state
		.storage
		.delete_older_than(storage::PREFIX, cutoff, storage::is_export_key)
		.await?;
	if deleted > 0 {
		tracing::info!(deleted, "Deleted expired contact exports");
	}
	Ok(())
}

/// Schedules [`run`]; call once from `main`.
pub fn spawn(state: AppState) -> JoinHandle<()> {
	reloop_service::cron::spawn("contacts-export-cleanup", PATTERN, move || {
		let state = state.clone();
		async move { run(&state).await }
	})
}
