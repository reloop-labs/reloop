//! The `campaign-send` BullMQ queue (`queues/campaign.queue.ts`) over
//! [`reloop_service::jobs`] (the official BullMQ Rust client, same Lua
//! scripts as Node BullMQ). Queue name, Redis prefix (`bull`), job names,
//! job ids, job data and job options are the TypeScript ones, so TS and
//! Rust workers can share the queue during a cutover and in-flight jobs
//! carry on in either runtime.
//!
//! Lookups (job state, "does this campaign have a queued send") read the
//! queue's Redis structures directly and only look at job *ids*: one cheap
//! pass over the live lists instead of loading every job hash.

use std::{sync::Arc, time::Duration};

use reloop_service::{
	cache::Redis,
	jobs::{self, JobOptions, Queue, RedisConnection},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::OnceCell;

pub const QUEUE: &str = "campaign-send";
/// BullMQ's default key prefix (TS passes none).
pub const PREFIX: &str = "bull";
pub const JOB_START: &str = "start_campaign";
pub const JOB_BATCH: &str = "send_batch";
/// `defaultJobOptions.attempts`.
pub const ATTEMPTS: u32 = 5;
/// `defaultJobOptions.backoff`: `{type: "exponential", delay: 2000}`.
pub const BACKOFF_BASE: Duration = Duration::from_secs(2);
/// `defaultJobOptions.removeOnComplete: {count: 200}`.
pub const KEEP_COMPLETED: usize = 200;
/// `defaultJobOptions.removeOnFail: {count: 500}`.
pub const KEEP_FAILED: usize = 500;
/// Worker `concurrency: 3`.
pub const WORKER_CONCURRENCY: usize = 3;

/// `CampaignJobData`, field for field (`type` is the tag).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
	tag = "type",
	rename_all = "snake_case",
	rename_all_fields = "camelCase"
)]
pub enum CampaignJobData {
	StartCampaign {
		campaign_id: String,
		organization_id: String,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		api_key_id: Option<String>,
	},
	SendBatch {
		campaign_id: String,
		organization_id: String,
		#[serde(default)]
		batch_index: u32,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		api_key_id: Option<String>,
		/// Legacy fan-out jobs may still carry a frozen recipient list.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		recipient_ids: Option<Vec<String>>,
	},
}

pub fn start_job_id(campaign_id: &str) -> String {
	format!("campaign-start-{campaign_id}")
}

pub fn batch_job_id(campaign_id: &str, batch_index: u32) -> String {
	format!("campaign-send-{campaign_id}-{batch_index}")
}

fn batch_id_prefix(campaign_id: &str) -> String {
	format!("campaign-send-{campaign_id}-")
}

/// The options every campaign job is added with: TS `defaultJobOptions`
/// plus `jobId` / `delay`.
pub fn job_options(job_id: String, delay: Duration) -> JobOptions {
	JobOptions {
		job_id: Some(job_id),
		delay: (!delay.is_zero()).then(|| u64::try_from(delay.as_millis()).unwrap_or(u64::MAX)),
		attempts: Some(ATTEMPTS),
		backoff: Some(jobs::exponential(BACKOFF_BASE)),
		remove_on_complete: Some(jobs::keep(KEEP_COMPLETED)),
		remove_on_fail: Some(jobs::keep(KEEP_FAILED)),
		..Default::default()
	}
}

/// Where a job id currently sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
	Active,
	Waiting,
	Delayed,
	Finished,
}

/// The queue handle in `AppState`. Connects on first use, so the service
/// boots while Redis is down (like the TS `Queue`).
#[derive(Clone)]
pub struct CampaignQueue {
	/// [`QUEUE`]; tests use a throwaway name.
	name: String,
	conn: RedisConnection,
	queue: Arc<OnceCell<Queue<Value>>>,
	/// Raw reads of the queue's lists and sets.
	redis: Redis,
}

impl CampaignQueue {
	pub fn new(redis_url: &str, redis: Redis) -> Self {
		Self::named(QUEUE, redis_url, redis)
	}

	/// Another queue with the same layout (tests).
	pub fn named(name: &str, redis_url: &str, redis: Redis) -> Self {
		Self {
			name: name.to_string(),
			conn: RedisConnection::new(redis_url),
			queue: Arc::new(OnceCell::new()),
			redis,
		}
	}

	pub fn redis_url(&self) -> &str {
		self.conn.url()
	}

	pub fn connection(&self) -> &RedisConnection {
		&self.conn
	}

	pub fn name(&self) -> &str {
		&self.name
	}

	fn key(&self, name: &str) -> String {
		format!("{PREFIX}:{}:{name}", self.name)
	}

	async fn queue(&self) -> anyhow::Result<&Queue<Value>> {
		Ok(self
			.queue
			.get_or_try_init(|| jobs::open_queue_in(&self.conn, PREFIX, &self.name))
			.await?)
	}

	/// `getJob(id).getState()` from ids alone; `None` when the job is gone.
	pub async fn job_state(&self, job_id: &str) -> anyhow::Result<Option<JobState>> {
		let mut conn = self.redis.conn().await?;
		let exists: bool = redis::cmd("EXISTS")
			.arg(self.key(job_id))
			.query_async(&mut conn)
			.await?;
		if !exists {
			return Ok(None);
		}
		for (list, state) in [
			("active", JobState::Active),
			("wait", JobState::Waiting),
			("paused", JobState::Waiting),
		] {
			let pos: Option<i64> = redis::cmd("LPOS")
				.arg(self.key(list))
				.arg(job_id)
				.query_async(&mut conn)
				.await?;
			if pos.is_some() {
				return Ok(Some(state));
			}
		}
		for (set, state) in [
			("delayed", JobState::Delayed),
			("prioritized", JobState::Waiting),
			("waiting-children", JobState::Waiting),
		] {
			let score: Option<f64> = redis::cmd("ZSCORE")
				.arg(self.key(set))
				.arg(job_id)
				.query_async(&mut conn)
				.await?;
			if score.is_some() {
				return Ok(Some(state));
			}
		}
		Ok(Some(JobState::Finished))
	}

	/// Ids of every job not yet finished (wait, paused, active, delayed,
	/// prioritized, waiting-children). One page per structure; the queue
	/// holds at most a couple of jobs per running campaign.
	async fn live_ids(&self, include_active: bool) -> anyhow::Result<Vec<String>> {
		let mut conn = self.redis.conn().await?;
		let mut ids = Vec::new();
		let lists: &[&str] = if include_active {
			&["wait", "paused", "active"]
		} else {
			&["wait", "paused"]
		};
		for list in lists {
			let page: Vec<String> = redis::cmd("LRANGE")
				.arg(self.key(list))
				.arg(0)
				.arg(-1)
				.query_async(&mut conn)
				.await?;
			ids.extend(page);
		}
		for set in ["delayed", "prioritized", "waiting-children"] {
			let page: Vec<String> = redis::cmd("ZRANGE")
				.arg(self.key(set))
				.arg(0)
				.arg(-1)
				.query_async(&mut conn)
				.await?;
			ids.extend(page);
		}
		Ok(ids)
	}

	/// `campaignHasQueuedSend`: a batch job for the campaign is waiting,
	/// delayed or running.
	pub async fn has_queued_send(&self, campaign_id: &str) -> anyhow::Result<bool> {
		let prefix = batch_id_prefix(campaign_id);
		Ok(self
			.live_ids(true)
			.await?
			.iter()
			.any(|id| id.starts_with(&prefix)))
	}

	/// BullMQ `job.remove()`; errors are ignored like TS's `.catch()`
	/// (a locked, i.e. running, job cannot be removed).
	async fn remove(&self, job_id: &str) {
		match self.queue().await {
			Ok(queue) => match queue.remove(job_id).await {
				Ok(true) => {}
				Ok(false) => tracing::debug!(job_id, "campaign job locked; not removed"),
				Err(error) => {
					tracing::debug!(job_id, error = %error, "campaign job not removed")
				}
			},
			Err(error) => tracing::warn!(
				job_id,
				error = format!("{error:#}"),
				"campaign queue unavailable"
			),
		}
	}

	async fn add(
		&self,
		name: &str,
		data: &CampaignJobData,
		opts: JobOptions,
	) -> anyhow::Result<()> {
		self.queue()
			.await?
			.add(name, serde_json::to_value(data)?, Some(opts))
			.await?;
		Ok(())
	}

	/// `enqueueCampaignStart`. A waiting or running start is kept; a delayed
	/// one is replaced (new time or new launching key); a finished one is
	/// removed so the id can be reused. Unlike TS, the launching key is put
	/// in the job (TS dropped it here, so scheduled and "send now" launches
	/// reached mail unscoped).
	pub async fn enqueue_start(
		&self,
		campaign_id: &str,
		organization_id: &str,
		api_key_id: Option<&str>,
		delay: Duration,
	) -> anyhow::Result<()> {
		let id = start_job_id(campaign_id);
		match self.job_state(&id).await? {
			Some(JobState::Active | JobState::Waiting) => return Ok(()),
			Some(JobState::Delayed | JobState::Finished) => self.remove(&id).await,
			None => {}
		}
		let data = CampaignJobData::StartCampaign {
			campaign_id: campaign_id.to_string(),
			organization_id: organization_id.to_string(),
			api_key_id: api_key_id.filter(|k| !k.is_empty()).map(str::to_string),
		};
		self.add(JOB_START, &data, job_options(id, delay)).await
	}

	/// `enqueueCampaignBatch`: a live job with the id wins.
	pub async fn enqueue_batch(
		&self,
		campaign_id: &str,
		organization_id: &str,
		batch_index: u32,
		api_key_id: Option<&str>,
		delay: Duration,
	) -> anyhow::Result<()> {
		let id = batch_job_id(campaign_id, batch_index);
		match self.job_state(&id).await? {
			Some(JobState::Active | JobState::Waiting | JobState::Delayed) => return Ok(()),
			Some(JobState::Finished) => self.remove(&id).await,
			None => {}
		}
		let data = CampaignJobData::SendBatch {
			campaign_id: campaign_id.to_string(),
			organization_id: organization_id.to_string(),
			batch_index,
			api_key_id: api_key_id.filter(|k| !k.is_empty()).map(str::to_string),
			recipient_ids: None,
		};
		self.add(JOB_BATCH, &data, job_options(id, delay)).await
	}

	/// Whether the campaign's start job is waiting, delayed or running.
	pub async fn has_live_start(&self, campaign_id: &str) -> anyhow::Result<bool> {
		Ok(matches!(
			self.job_state(&start_job_id(campaign_id)).await?,
			Some(JobState::Active | JobState::Waiting | JobState::Delayed)
		))
	}

	/// `cancelCampaignJobs`: removes the campaign's idle jobs. Running ones
	/// finish; they re-check the campaign status before every send.
	pub async fn cancel_jobs(&self, campaign_id: &str) -> anyhow::Result<()> {
		let start = start_job_id(campaign_id);
		let prefix = batch_id_prefix(campaign_id);
		for id in self.live_ids(false).await? {
			if id == start || id.starts_with(&prefix) {
				self.remove(&id).await;
			}
		}
		Ok(())
	}

	/// Deletes the whole queue (tests).
	#[cfg(test)]
	pub async fn obliterate(&self) -> anyhow::Result<()> {
		self.queue().await?.obliterate(true).await?;
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn job_data_matches_the_typescript_shape() {
		let start = CampaignJobData::StartCampaign {
			campaign_id: "cmp_1".into(),
			organization_id: "org_1".into(),
			api_key_id: Some("key_1".into()),
		};
		assert_eq!(
			serde_json::to_value(&start).unwrap(),
			json!({"type": "start_campaign", "campaignId": "cmp_1", "organizationId": "org_1", "apiKeyId": "key_1"})
		);
		let batch = CampaignJobData::SendBatch {
			campaign_id: "cmp_1".into(),
			organization_id: "org_1".into(),
			batch_index: 3,
			api_key_id: None,
			recipient_ids: None,
		};
		assert_eq!(
			serde_json::to_value(&batch).unwrap(),
			json!({"type": "send_batch", "campaignId": "cmp_1", "organizationId": "org_1", "batchIndex": 3})
		);
		// TS-produced data, including legacy fan-out jobs, decodes.
		let legacy: CampaignJobData = serde_json::from_value(json!({
			"type": "send_batch", "campaignId": "c", "organizationId": "o", "batchIndex": 2,
			"recipientIds": ["crcp_1"]
		}))
		.unwrap();
		assert!(
			matches!(legacy, CampaignJobData::SendBatch { recipient_ids: Some(ref ids), .. } if ids == &["crcp_1"])
		);
	}

	#[test]
	fn ids_match_typescript() {
		assert_eq!(start_job_id("cmp_1"), "campaign-start-cmp_1");
		assert_eq!(batch_job_id("cmp_1", 7), "campaign-send-cmp_1-7");
		assert!(batch_job_id("cmp_1", 0).starts_with(&batch_id_prefix("cmp_1")));
		assert!(!batch_job_id("cmp_12", 0).starts_with(&batch_id_prefix("cmp_1")));
	}

	#[test]
	fn options_match_the_typescript_defaults_on_the_wire() {
		let opts = serde_json::to_value(job_options(
			"campaign-start-c".into(),
			Duration::from_secs(5),
		))
		.unwrap();
		assert_eq!(opts["jobId"], "campaign-start-c");
		assert_eq!(opts["attempts"], 5);
		assert_eq!(opts["delay"], 5000);
		assert_eq!(
			opts["backoff"],
			json!({"type": "exponential", "delay": 2000})
		);
		assert_eq!(opts["removeOnComplete"], json!({"count": 200}));
		assert_eq!(opts["removeOnFail"], json!({"count": 500}));
		assert!(
			serde_json::to_value(job_options("x".into(), Duration::ZERO))
				.unwrap()
				.get("delay")
				.is_none()
		);
	}

	/// The options TS BullMQ stores for campaign jobs decode (the crate
	/// silently falls back to empty options when they don't, which would
	/// drop `attempts` and fail jobs on their first error).
	#[test]
	fn node_options_decode() {
		let node = json!({
			"attempts": 5, "backoff": {"type": "exponential", "delay": 2000},
			"removeOnComplete": {"count": 200}, "removeOnFail": {"count": 500},
			"jobId": "campaign-start-c", "delay": 0
		});
		let opts: JobOptions = serde_json::from_value(node).unwrap();
		assert_eq!(opts.attempts, Some(ATTEMPTS));
		assert_eq!(opts.job_id.as_deref(), Some("campaign-start-c"));
		assert!(matches!(
			opts.backoff,
			Some(jobs::BackoffStrategy::Exponential(2000))
		));
		// And they round-trip to what TS writes.
		assert_eq!(
			serde_json::to_value(&opts).unwrap(),
			serde_json::to_value(job_options("campaign-start-c".into(), Duration::ZERO))
				.unwrap()
				.as_object()
				.map(|o| {
					let mut o = o.clone();
					o.insert("delay".into(), json!(0));
					Value::Object(o)
				})
				.unwrap()
		);
	}
}
