//! The scheduled jobs, in UTC. Every replica runs every job (as the Bun
//! service did), so each one is safe to run concurrently.

pub mod cleanup_logs;
pub mod clear_reputation_suspects;
pub mod email_retention;
pub mod reconcile_pending;

use std::sync::Arc;

use reloop_service::cron;
use tokio::task::JoinHandle;

use super::IngestContext;

/// `(name, pattern)` of every job [`spawn_all`] starts.
pub const JOBS: [(&str, &str); 4] = [
	(cleanup_logs::NAME, cleanup_logs::PATTERN),
	(email_retention::NAME, email_retention::PATTERN),
	(reconcile_pending::NAME, reconcile_pending::PATTERN),
	(
		clear_reputation_suspects::NAME,
		clear_reputation_suspects::PATTERN,
	),
];

pub fn spawn_all(ctx: &Arc<IngestContext>) -> Vec<JoinHandle<()>> {
	let db = ctx.db.clone();
	let cleanup = cron::spawn(cleanup_logs::NAME, cleanup_logs::PATTERN, move || {
		cleanup_logs::run(db.clone())
	});
	let db = ctx.db.clone();
	let mode = email_retention::parse_mode(Some(&ctx.config.email_retention_mode));
	let retention = cron::spawn(email_retention::NAME, email_retention::PATTERN, move || {
		email_retention::run(db.clone(), mode)
	});
	let reconcile_ctx = ctx.clone();
	let reconcile = cron::spawn(
		reconcile_pending::NAME,
		reconcile_pending::PATTERN,
		move || {
			let ctx = reconcile_ctx.clone();
			async move { reconcile_pending::run(&ctx).await }
		},
	);
	let db = ctx.db.clone();
	let suspects = cron::spawn(
		clear_reputation_suspects::NAME,
		clear_reputation_suspects::PATTERN,
		move || clear_reputation_suspects::run(db.clone()),
	);
	tracing::info!(jobs = ?JOBS, "Cron jobs scheduled");
	vec![cleanup, retention, reconcile, suspects]
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn patterns_match_the_ts_crons() {
		assert_eq!(
			JOBS,
			[
				("cleanup-old-logs", "0 0 * * *"),
				("email-retention", "0 2 * * *"),
				("reconcile-stuck-pending", "*/5 * * * *"),
				("clear-reputation-suspects", "*/5 * * * *"),
			]
		);
	}

	/// `cron::spawn` panics on a pattern it cannot parse, so starting every
	/// job (then aborting it) proves all four patterns are valid croner
	/// patterns.
	#[tokio::test]
	async fn every_pattern_parses() {
		for (name, pattern) in JOBS {
			let handle = cron::spawn(name, pattern, || async { Ok(()) });
			tokio::task::yield_now().await;
			assert!(!handle.is_finished(), "{name} stopped at once");
			handle.abort();
		}
	}
}
