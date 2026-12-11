//! The `automation-queue` BullMQ queue (`queues/automation.queue.ts`) over
//! [`reloop_service::jobs`]. Queue name, Redis prefix (`bull`), job name,
//! job id, job data and job options are the TypeScript ones, so TS and Rust
//! workers share the queue during a cutover and in-flight (also delayed) jobs
//! carry on in either runtime.
//!
//! Jobs carry TS's `removeOnComplete: {count: 200}` / `removeOnFail:
//! {count: 500}`, so finished jobs are trimmed the same way whichever runtime
//! produced or ran them.

use std::{sync::Arc, time::Duration};

use reloop_service::jobs::{self, BullmqResult, JobOptions, Queue, RedisConnection};

/// `removeOnComplete: {count: 200}`.
pub const KEEP_COMPLETED: usize = 200;
/// `removeOnFail: {count: 500}`.
pub const KEEP_FAILED: usize = 500;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::OnceCell;

pub const QUEUE: &str = "automation-queue";
/// The only job type (`AutomationJobData.type` and the job name).
pub const JOB_RUN_STEP: &str = "run_step";
/// `defaultJobOptions.attempts`.
pub const ATTEMPTS: u32 = 5;
/// `defaultJobOptions.backoff`: `{type: "exponential", delay: 2000}`.
pub const BACKOFF_BASE: Duration = Duration::from_secs(2);
/// Worker `concurrency: 10`.
pub const WORKER_CONCURRENCY: usize = 10;

/// `AutomationJobData`, field for field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationJobData {
	#[serde(rename = "type")]
	pub kind: String,
	pub enrollment_id: String,
	pub step_run_id: String,
	/// Only logged: the enrollment row is the authority on the organization.
	pub organization_id: String,
}

/// One step run to (re)queue (`enqueueAutomationStep`'s params).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnqueueStep {
	pub enrollment_id: String,
	pub step_run_id: String,
	pub organization_id: String,
	pub delay: Duration,
}

/// `automationStepJobId`.
pub fn job_id(step_run_id: &str) -> String {
	format!("auto-step-{step_run_id}")
}

/// The queue's `defaultJobOptions` plus `jobId` / `delay`.
pub fn job_options(job_id: String, delay: Duration) -> JobOptions {
	JobOptions {
		job_id: Some(job_id),
		delay: Some(u64::try_from(delay.as_millis()).unwrap_or(u64::MAX)),
		attempts: Some(ATTEMPTS),
		backoff: Some(jobs::exponential(BACKOFF_BASE)),
		remove_on_complete: Some(jobs::keep(KEEP_COMPLETED)),
		remove_on_fail: Some(jobs::keep(KEEP_FAILED)),
		..Default::default()
	}
}

pub fn job_data(step: &EnqueueStep) -> AutomationJobData {
	AutomationJobData {
		kind: JOB_RUN_STEP.to_string(),
		enrollment_id: step.enrollment_id.clone(),
		step_run_id: step.step_run_id.clone(),
		organization_id: step.organization_id.clone(),
	}
}

/// Where a job id currently sits (read from the queue's Redis structures by
/// id only, independent of the BullMQ client and of how the job hash was
/// encoded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
	/// Waiting, paused, prioritized, delayed or running: it still covers its
	/// step.
	Live,
	/// Completed or failed (still stored).
	Finished,
}

/// The queue handle. Connects on first use (the service boots while Redis is
/// down, like the TS `Queue`); both connections reconnect on their own.
#[derive(Clone)]
pub struct AutomationQueue {
	name: String,
	prefix: String,
	conn: RedisConnection,
	queue: Arc<OnceCell<Queue<Value>>>,
	raw: Arc<OnceCell<redis::aio::ConnectionManager>>,
}

impl AutomationQueue {
	pub fn new(redis_url: &str) -> Self {
		Self::named(redis_url, jobs::PREFIX, QUEUE)
	}

	/// Another prefix / name with the same layout (tests).
	pub fn named(redis_url: &str, prefix: &str, name: &str) -> Self {
		Self {
			name: name.to_string(),
			prefix: prefix.to_string(),
			conn: RedisConnection::new(redis_url),
			queue: Arc::new(OnceCell::new()),
			raw: Arc::new(OnceCell::new()),
		}
	}

	pub fn name(&self) -> &str {
		&self.name
	}

	pub fn prefix(&self) -> &str {
		&self.prefix
	}

	pub fn connection(&self) -> &RedisConnection {
		&self.conn
	}

	fn key(&self, suffix: &str) -> String {
		format!("{}:{}:{suffix}", self.prefix, self.name)
	}

	async fn queue(&self) -> BullmqResult<&Queue<Value>> {
		self.queue
			.get_or_try_init(|| jobs::open_queue_in(&self.conn, &self.prefix, &self.name))
			.await
	}

	async fn raw(&self) -> anyhow::Result<redis::aio::ConnectionManager> {
		let conn = self
			.raw
			.get_or_try_init(|| async {
				let client = redis::Client::open(self.conn.url())?;
				redis::aio::ConnectionManager::new(client).await
			})
			.await?;
		Ok(conn.clone())
	}

	/// BullMQ's `getJob(id)?.getState()` collapsed to live / finished;
	/// `None` when there is no such job.
	pub async fn job_state(&self, job_id: &str) -> anyhow::Result<Option<JobState>> {
		let mut conn = self.raw().await?;
		let exists: bool = redis::cmd("EXISTS")
			.arg(self.key(job_id))
			.query_async(&mut conn)
			.await?;
		if !exists {
			return Ok(None);
		}
		for list in ["active", "wait", "paused"] {
			let pos: Option<i64> = redis::cmd("LPOS")
				.arg(self.key(list))
				.arg(job_id)
				.query_async(&mut conn)
				.await?;
			if pos.is_some() {
				return Ok(Some(JobState::Live));
			}
		}
		for set in ["delayed", "prioritized", "waiting-children"] {
			let score: Option<f64> = redis::cmd("ZSCORE")
				.arg(self.key(set))
				.arg(job_id)
				.query_async(&mut conn)
				.await?;
			if score.is_some() {
				return Ok(Some(JobState::Live));
			}
		}
		Ok(Some(JobState::Finished))
	}

	/// `enqueueAutomationStep`: a job with this step run's id that is still
	/// waiting, delayed or running wins (it already covers the step); a
	/// finished one is removed so the id can be reused.
	pub async fn enqueue(&self, step: &EnqueueStep) -> anyhow::Result<()> {
		let id = job_id(&step.step_run_id);
		match self.job_state(&id).await? {
			Some(JobState::Live) => return Ok(()),
			Some(JobState::Finished) => {
				// Errors ignored like TS's `.catch()`: if it is somehow locked,
				// `add` below keeps the existing job.
				if let Err(error) = self.queue().await?.remove(&id).await {
					tracing::debug!(job_id = %id, error = %error, "automation job not removed");
				}
			}
			None => {}
		}
		let data = serde_json::to_value(job_data(step))?;
		self.queue()
			.await?
			.add(JOB_RUN_STEP, data, Some(job_options(id, step.delay)))
			.await?;
		Ok(())
	}

	/// Deletes the whole queue (tests).
	#[cfg(test)]
	pub async fn obliterate(&self) -> anyhow::Result<()> {
		let mut conn = self.raw().await?;
		let keys: Vec<String> = redis::cmd("KEYS")
			.arg(format!("{}:{}:*", self.prefix, self.name))
			.query_async(&mut conn)
			.await?;
		for chunk in keys.chunks(500) {
			let _: () = redis::cmd("DEL").arg(chunk).query_async(&mut conn).await?;
		}
		Ok(())
	}

	/// A job hash field (tests).
	#[cfg(test)]
	pub async fn job_field(&self, id: &str, field: &str) -> anyhow::Result<Option<String>> {
		let mut conn = self.raw().await?;
		Ok(redis::cmd("HGET")
			.arg(self.key(id))
			.arg(field)
			.query_async(&mut conn)
			.await?)
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn data_matches_the_typescript_shape() {
		let data = job_data(&EnqueueStep {
			enrollment_id: "enr_1".into(),
			step_run_id: "astep_1".into(),
			organization_id: "org_1".into(),
			delay: Duration::ZERO,
		});
		assert_eq!(
			serde_json::to_value(&data).unwrap(),
			json!({"type": "run_step", "enrollmentId": "enr_1", "stepRunId": "astep_1", "organizationId": "org_1"})
		);
		let from_ts: AutomationJobData = serde_json::from_value(json!({
			"type": "run_step", "enrollmentId": "e", "stepRunId": "s", "organizationId": "o"
		}))
		.unwrap();
		assert_eq!(from_ts.step_run_id, "s");
	}

	#[test]
	fn ids_and_options_match_typescript() {
		assert_eq!(job_id("astep_1"), "auto-step-astep_1");
		let opts =
			serde_json::to_value(job_options(job_id("a"), Duration::from_millis(86_400_000)))
				.unwrap();
		assert_eq!(opts["jobId"], "auto-step-a");
		assert_eq!(opts["attempts"], 5);
		assert_eq!(opts["delay"], 86_400_000);
		assert_eq!(
			opts["backoff"],
			json!({"type": "exponential", "delay": 2000})
		);
		assert_eq!(opts["removeOnComplete"], json!({"count": 200}));
		assert_eq!(opts["removeOnFail"], json!({"count": 500}));
		// TS writes `delay: Math.max(0, delayMs ?? 0)`, so 0 is explicit.
		let now = serde_json::to_value(job_options("x".into(), Duration::ZERO)).unwrap();
		assert_eq!(now["delay"], 0);
	}

	#[test]
	fn node_written_options_decode() {
		let node = json!({
			"attempts": 5, "backoff": {"type": "exponential", "delay": 2000},
			"removeOnComplete": {"count": 200}, "removeOnFail": {"count": 500},
			"jobId": "auto-step-astep_1", "delay": 0
		});
		let opts: JobOptions = serde_json::from_value(node).unwrap();
		assert_eq!(opts.attempts, Some(5));
		assert_eq!(
			serde_json::to_value(opts.backoff).unwrap(),
			serde_json::to_value(jobs::exponential(BACKOFF_BASE)).unwrap()
		);
	}
}
