//! The `automation-queue` worker (`queues/automation.worker.ts`):
//! concurrency 10, each `run_step` job runs [`executor::execute_step`]. A
//! handler error retries the job per its options (5 attempts, exponential
//! from 2 s), exactly as a thrown error in the TS worker.

use std::{sync::Arc, time::Duration};

use reloop_service::jobs::{self, BullmqResult, HandlerError, Job, WorkerConfig, WorkerHandle};
use serde_json::Value;
use sqlx::PgPool;
use tokio::{sync::Mutex, task::JoinHandle};

use super::{
	executor::{self, Deps},
	queue::{AutomationJobData, AutomationQueue, JOB_RUN_STEP, WORKER_CONCURRENCY},
};
use crate::state::AppState;

pub type WorkerSlot = Arc<Mutex<Option<WorkerHandle>>>;

/// The production worker settings: concurrency 10, the queue's prefix,
/// `removeOnComplete: 200` / `removeOnFail: 500` as retention.
pub fn config(queue: &AutomationQueue) -> WorkerConfig {
	WorkerConfig {
		concurrency: WORKER_CONCURRENCY,
		prefix: queue.prefix().to_string(),
		..WorkerConfig::default()
	}
}

/// Whether this is the job's last attempt (`attemptsMade + 1 >= attempts`).
fn final_attempt(job: &Job) -> bool {
	job.attempts_made() + 1 >= job.opts().attempts.unwrap_or(1)
}

/// Runs one job. Data that doesn't decode, or another job type, completes
/// without retrying (retrying can't fix it), as TS does.
pub async fn handle(db: &PgPool, deps: &Deps, job: &Job, data: Value) -> Result<(), HandlerError> {
	let last = final_attempt(job);
	let data: AutomationJobData = match serde_json::from_value(data) {
		Ok(data) => data,
		Err(error) => {
			tracing::error!(job_id = %job.id(), error = %error, "automation job data does not decode; dropped");
			return Ok(());
		}
	};
	if data.kind != JOB_RUN_STEP {
		tracing::warn!(job_id = %job.id(), kind = %data.kind, "unknown automation job type");
		return Ok(());
	}
	tracing::info!(
		job_id = %job.id(),
		enrollment_id = %data.enrollment_id,
		step_run_id = %data.step_run_id,
		"processing automation step"
	);
	executor::execute_step(db, deps, &data, last)
		.await
		.map_err(|error| -> HandlerError { Box::new(error) })
}

/// Starts a worker on `queue` with `config`.
pub async fn start(
	db: PgPool,
	deps: Deps,
	queue: &AutomationQueue,
	config: WorkerConfig,
) -> BullmqResult<WorkerHandle> {
	jobs::spawn_worker(
		queue.connection(),
		queue.name(),
		config,
		move |job: Job, data: Value, _cancel| {
			let (db, deps) = (db.clone(), deps.clone());
			async move { handle(&db, &deps, &job, data).await }
		},
	)
	.await
}

/// Starts the production worker in the background, retrying while Redis is
/// down. The slot holds it once running.
pub fn spawn(state: AppState) -> (WorkerSlot, JoinHandle<()>) {
	let slot: WorkerSlot = Arc::default();
	let starter = tokio::spawn({
		let slot = slot.clone();
		async move {
			let engine = &state.engine;
			let mut backoff = Duration::from_secs(1);
			loop {
				let started = start(
					state.db.clone(),
					engine.deps().clone(),
					engine.queue(),
					config(engine.queue()),
				)
				.await;
				match started {
					Ok(handle) => {
						*slot.lock().await = Some(handle);
						return;
					}
					Err(error) => {
						tracing::warn!(
							error = %error,
							retry_in_s = backoff.as_secs(),
							"automation worker start failed"
						);
						tokio::time::sleep(backoff).await;
						backoff = (backoff * 2).min(Duration::from_secs(30));
					}
				}
			}
		}
	});
	(slot, starter)
}
