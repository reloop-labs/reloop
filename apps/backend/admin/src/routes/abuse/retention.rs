//! Retention of abuse-event content. An event's body excerpt and URLs (what
//! a reviewer needs, and what may carry recipient data) are cleared after
//! `rules::RETENTION_REVIEWED_DAYS` (30) once the event is dismissed or was
//! only flagged (`allowed`), and after `rules::RETENTION_MAX_DAYS` (90) for
//! every event. The rest of the row (reasons, evidence, subject, sender,
//! status) stays for the account's history.
//!
//! Every replica runs the hourly sweep; the update is idempotent, so
//! concurrent sweeps only split the work.

use std::time::Duration;

use chrono::Duration as Days;

use super::{db, rules, service::now_utc};
use crate::state::AppState;

const INTERVAL: Duration = Duration::from_secs(60 * 60);
/// Rows cleared per statement; the sweep repeats until a batch is short.
const BATCH: i64 = 1_000;

/// One sweep: clears expired content in batches; returns how many rows.
pub async fn sweep(pool: &sqlx::PgPool) -> sqlx::Result<u64> {
	let now = now_utc();
	let reviewed_before = now - Days::days(rules::RETENTION_REVIEWED_DAYS);
	let all_before = now - Days::days(rules::RETENTION_MAX_DAYS);
	let mut total = 0;
	loop {
		let cleared = db::scrub_expired_content(pool, reviewed_before, all_before, BATCH).await?;
		total += cleared;
		if cleared < BATCH as u64 {
			return Ok(total);
		}
	}
}

/// Starts the hourly sweep in the background.
pub fn spawn(state: &AppState) {
	let pool = state.db.clone();
	tokio::spawn(async move {
		let mut interval = tokio::time::interval(INTERVAL);
		interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
		loop {
			interval.tick().await;
			match sweep(&pool).await {
				Ok(0) => {}
				Ok(cleared) => tracing::info!(cleared, "Cleared expired abuse-event content"),
				Err(error) => tracing::warn!(error = %error, "Abuse-event retention sweep failed"),
			}
		}
	});
}
