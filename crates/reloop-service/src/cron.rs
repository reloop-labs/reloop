//! Scheduled jobs, a port of `@elysiajs/cron`. Both sides use croner (the
//! JS library and its Rust port by the same author), so a pattern means the
//! same thing in either: 5 fields, or 6 with leading seconds, and day-of-month
//! OR day-of-week when both are set (croner's default `legacyMode`).
//!
//! Times are UTC. `@elysiajs/cron` passes no `timezone`, so croner used the
//! process timezone, and the Bun containers run in UTC; fixing UTC here keeps
//! "0 2 * * *" at 02:00 UTC even on a laptop in another zone.
//!
//! Every replica runs every job, as with the Bun services, so jobs must stay
//! safe to run concurrently across replicas (idempotent SQL, row locks).

use std::{str::FromStr, time::Instant};

use anyhow::Context;
use chrono::{DateTime, Utc};
use croner::Cron;
use tokio::task::JoinHandle;

fn parse(pattern: &str) -> anyhow::Result<Cron> {
	Cron::from_str(pattern).with_context(|| format!("invalid cron pattern {pattern:?}"))
}

/// The first time matching `cron` strictly after `after`.
fn next_run(cron: &Cron, after: DateTime<Utc>) -> anyhow::Result<DateTime<Utc>> {
	cron.find_next_occurrence(&after, false)
		.context("no next cron occurrence")
}

/// Runs `job` on the 5-field cron `pattern` (UTC), e.g. "*/5 * * * *". Runs
/// never overlap; a run that errors is logged and the schedule continues.
///
/// Ticks that pass while a run is still going are skipped rather than queued
/// (croner's `protect` behavior), so a slow run cannot pile up work. Each run
/// executes in its own task, so a panicking job is logged like an error and
/// does not end the schedule. The schedule lives as long as the Tokio runtime
/// (until `main` returns after `server::serve`); a run in progress at that
/// point is dropped, so jobs should commit in small batches.
///
/// # Panics
///
/// When `pattern` does not parse. Patterns are constants, so this fails at
/// boot, where `@elysiajs/cron` threw too.
pub fn spawn<F, Fut>(name: &'static str, pattern: &'static str, job: F) -> JoinHandle<()>
where
	F: Fn() -> Fut + Send + Sync + 'static,
	Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
{
	let cron = parse(pattern).unwrap_or_else(|error| panic!("cron job {name}: {error:#}"));
	tokio::spawn(async move {
		let mut last: Option<DateTime<Utc>> = None;
		loop {
			// Never schedule from before the previous tick: if the sleep woke
			// a hair early by the wall clock, `now` could still match it.
			let now = Utc::now();
			let after = last.map_or(now, |last| last.max(now));
			let next = match next_run(&cron, after) {
				Ok(next) => next,
				Err(error) => {
					tracing::error!(
						job = name,
						pattern,
						error = format!("{error:#}"),
						"cron schedule ended"
					);
					return;
				}
			};
			last = Some(next);
			let wait = (next - Utc::now()).to_std().unwrap_or_default();
			tokio::time::sleep(wait).await;

			tracing::info!(job = name, "cron run started");
			let started = Instant::now();
			let outcome = tokio::spawn(job()).await;
			let duration_ms = started.elapsed().as_millis() as u64;
			match outcome {
				Ok(Ok(())) => tracing::info!(job = name, duration_ms, "cron run finished"),
				Ok(Err(error)) => tracing::error!(
					job = name,
					duration_ms,
					error = format!("{error:#}"),
					"cron run failed"
				),
				Err(error) => tracing::error!(
					job = name,
					duration_ms,
					error = %error,
					"cron run panicked"
				),
			}
		}
	})
}

#[cfg(test)]
mod tests {
	use std::{
		sync::{
			Arc,
			atomic::{AtomicUsize, Ordering},
		},
		time::Duration,
	};

	use chrono::TimeZone;

	use super::*;

	fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
		Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
	}

	fn next(pattern: &str, after: DateTime<Utc>) -> DateTime<Utc> {
		next_run(&parse(pattern).unwrap(), after).unwrap()
	}

	#[test]
	fn daily_at_midnight() {
		assert_eq!(
			next("0 0 * * *", at(2026, 12, 10, 13, 45, 7)),
			at(2026, 12, 11, 0, 0, 0)
		);
		// Strictly after: a run that ends within its own second is not rerun.
		assert_eq!(
			next("0 0 * * *", at(2026, 12, 31, 0, 0, 0)),
			at(2027, 1, 1, 0, 0, 0)
		);
	}

	#[test]
	fn every_five_minutes() {
		assert_eq!(
			next("*/5 * * * *", at(2026, 12, 10, 13, 41, 30)),
			at(2026, 12, 10, 13, 45, 0)
		);
		assert_eq!(
			next("*/5 * * * *", at(2026, 12, 10, 13, 45, 0)),
			at(2026, 12, 10, 13, 50, 0)
		);
		assert_eq!(
			next("*/5 * * * *", at(2026, 12, 10, 23, 59, 59)),
			at(2026, 12, 11, 0, 0, 0)
		);
	}

	#[test]
	fn daily_at_two_utc() {
		assert_eq!(
			next("0 2 * * *", at(2026, 12, 10, 1, 59, 59)),
			at(2026, 12, 10, 2, 0, 0)
		);
		assert_eq!(
			next("0 2 * * *", at(2026, 12, 10, 2, 0, 0)),
			at(2026, 12, 11, 2, 0, 0)
		);
	}

	#[test]
	fn rejects_invalid_patterns() {
		assert!(parse("not a cron").is_err());
		assert!(parse("61 * * * *").is_err());
	}

	#[tokio::test]
	async fn runs_never_overlap_and_errors_do_not_stop_the_schedule() {
		let runs = Arc::new(AtomicUsize::new(0));
		let running = Arc::new(AtomicUsize::new(0));
		let max_running = Arc::new(AtomicUsize::new(0));
		// Every second, with runs longer than a second.
		let handle = spawn("test-job", "* * * * * *", {
			let (runs, running, max_running) = (runs.clone(), running.clone(), max_running.clone());
			move || {
				let (runs, running, max_running) =
					(runs.clone(), running.clone(), max_running.clone());
				async move {
					let now = running.fetch_add(1, Ordering::SeqCst) + 1;
					max_running.fetch_max(now, Ordering::SeqCst);
					tokio::time::sleep(Duration::from_millis(1200)).await;
					running.fetch_sub(1, Ordering::SeqCst);
					let run = runs.fetch_add(1, Ordering::SeqCst);
					anyhow::ensure!(run != 0, "first run fails");
					Ok(())
				}
			}
		});
		tokio::time::timeout(Duration::from_secs(8), async {
			while runs.load(Ordering::SeqCst) < 2 {
				tokio::time::sleep(Duration::from_millis(20)).await;
			}
		})
		.await
		.expect("schedule stopped after a failed run");
		assert_eq!(max_running.load(Ordering::SeqCst), 1);
		assert!(!handle.is_finished());
		handle.abort();
	}
}
