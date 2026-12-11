//! `webhook-delivery-queue`: the BullMQ queue shared with the TS workflow
//! worker and anything else that still writes to it. Job name, job id,
//! data and options are exactly `webhookDeliveryJobOptions`'
//! (`packages/webhook-delivery/src/retry-schedule.ts`), so a job added here
//! is run by either worker and vice versa.

use std::{sync::Arc, time::Duration};

use futures_util::future::BoxFuture;
use redis::AsyncCommands;
use reloop_service::jobs::{self, BackoffStrategy, JobOptions, Queue, RedisConnection};

use reloop_webhook_delivery::constants::{
	WEBHOOK_DELIVERY_JOB, WEBHOOK_DELIVERY_QUEUE, WEBHOOK_RETRY_BACKOFF_TYPE,
};
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;

/// `WebhookDeliveryJobData`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryJobData {
	pub delivery_id: String,
}

/// `webhookDeliveryJobOptions(deliveryId, {attempts, delayMs})`, field for
/// field: job id = delivery id, `webhook-retry` backoff, keep 500 completed
/// and 1000 failed jobs.
pub fn job_options(delivery_id: &str, attempts: u32, delay_ms: u64) -> JobOptions {
	JobOptions {
		job_id: Some(delivery_id.to_string()),
		attempts: Some(attempts),
		delay: (delay_ms > 0).then_some(delay_ms),
		backoff: Some(BackoffStrategy::Custom(
			WEBHOOK_RETRY_BACKOFF_TYPE.to_string(),
		)),
		remove_on_complete: Some(jobs::keep(500)),
		remove_on_fail: Some(jobs::keep(1000)),
		..JobOptions::default()
	}
}

/// The `webhook-retry` backoff strategy (the TS worker's
/// `settings.backoffStrategy`): the documented schedule for
/// `webhook-retry`, 0 (retry now) for any other custom type.
pub fn webhook_retry_backoff(attempts_made: u32, kind: &str) -> Duration {
	if kind == WEBHOOK_RETRY_BACKOFF_TYPE {
		Duration::from_millis(reloop_webhook_delivery::retry::get_webhook_retry_delay_ms(
			attempts_made,
		))
	} else {
		Duration::ZERO
	}
}

/// Where the dispatcher, the enqueue subscriber and the sweeper put work.
/// A trait so tests can record calls or fail them.
pub trait DeliveryEnqueue: Send + Sync {
	/// `enqueueWebhookDelivery`. A second add for the same id is a no-op.
	fn enqueue(
		&self,
		delivery_id: &str,
		attempts: u32,
		delay_ms: u64,
	) -> BoxFuture<'_, anyhow::Result<()>>;
	/// `webhookDeliveryJobExists`: BullMQ still holds a job (any state).
	fn job_exists(&self, delivery_id: &str) -> BoxFuture<'_, anyhow::Result<bool>>;
}

pub type SharedQueue = Arc<dyn DeliveryEnqueue>;

/// The real queue. Opened on first use and reopened after a failure, so the
/// service boots while Redis is down.
pub struct BullDeliveryQueue {
	conn: RedisConnection,
	prefix: String,
	queue: OnceCell<Queue<DeliveryJobData>>,
	redis: OnceCell<redis::aio::MultiplexedConnection>,
}

impl BullDeliveryQueue {
	pub fn new(conn: RedisConnection) -> Self {
		Self::with_prefix(conn, jobs::PREFIX)
	}

	pub fn with_prefix(conn: RedisConnection, prefix: &str) -> Self {
		Self {
			conn,
			prefix: prefix.to_string(),
			queue: OnceCell::new(),
			redis: OnceCell::new(),
		}
	}

	async fn queue(&self) -> anyhow::Result<&Queue<DeliveryJobData>> {
		Ok(self
			.queue
			.get_or_try_init(|| {
				jobs::open_queue_in(&self.conn, &self.prefix, WEBHOOK_DELIVERY_QUEUE)
			})
			.await?)
	}

	async fn redis(&self) -> anyhow::Result<redis::aio::MultiplexedConnection> {
		Ok(self
			.redis
			.get_or_try_init(|| async {
				redis::Client::open(self.conn.url())?
					.get_multiplexed_async_connection()
					.await
			})
			.await?
			.clone())
	}
}

/// Redis calls from the dispatch path get this long; a hung Redis must not
/// hold bus handlers (and their database connections) forever.
const REDIS_DEADLINE: Duration = Duration::from_secs(5);

impl DeliveryEnqueue for BullDeliveryQueue {
	fn enqueue(
		&self,
		delivery_id: &str,
		attempts: u32,
		delay_ms: u64,
	) -> BoxFuture<'_, anyhow::Result<()>> {
		let delivery_id = delivery_id.to_string();
		Box::pin(async move {
			let add = async {
				let queue = self.queue().await?;
				let options = job_options(&delivery_id, attempts, delay_ms);
				queue
					.add(
						WEBHOOK_DELIVERY_JOB,
						DeliveryJobData {
							delivery_id: delivery_id.clone(),
						},
						Some(options),
					)
					.await?;
				anyhow::Ok(())
			};
			tokio::time::timeout(REDIS_DEADLINE, add)
				.await
				.map_err(|_| anyhow::anyhow!("queueing the webhook delivery timed out"))?
		})
	}

	fn job_exists(&self, delivery_id: &str) -> BoxFuture<'_, anyhow::Result<bool>> {
		// `Queue.getJob` is "the job hash exists"; EXISTS avoids decoding it.
		let key = format!("{}:{WEBHOOK_DELIVERY_QUEUE}:{delivery_id}", self.prefix);
		Box::pin(async move {
			let check = async {
				let mut redis = self.redis().await?;
				let exists: bool = redis.exists(&key).await?;
				anyhow::Ok(exists)
			};
			tokio::time::timeout(REDIS_DEADLINE, check)
				.await
				.map_err(|_| anyhow::anyhow!("checking the webhook delivery job timed out"))?
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The opts TS writes (`webhookDeliveryJobOptions`). The crate writes
	/// a custom backoff with `delay: 0`, which Node's strategy ignores.
	#[test]
	fn job_options_serialize_like_typescript() {
		assert_eq!(
			serde_json::to_value(job_options("whde_1", 7, 0)).unwrap(),
			serde_json::json!({
				"jobId": "whde_1",
				"attempts": 7,
				"backoff": {"type": "webhook-retry", "delay": 0},
				"removeOnComplete": {"count": 500},
				"removeOnFail": {"count": 1000},
			})
		);
		let delayed = serde_json::to_value(job_options("whde_1", 3, 1500)).unwrap();
		assert_eq!(delayed["delay"], 1500);
		assert_eq!(
			serde_json::to_string(&DeliveryJobData {
				delivery_id: "whde_1".into()
			})
			.unwrap(),
			r#"{"deliveryId":"whde_1"}"#
		);
	}

	/// A Node-written job's opts decode.
	#[test]
	fn node_written_options_decode() {
		let opts: JobOptions = serde_json::from_str(
			r#"{"jobId":"whde_1","attempts":7,"backoff":{"type":"webhook-retry"},"removeOnComplete":{"count":500},"removeOnFail":{"count":1000}}"#,
		)
		.unwrap();
		assert_eq!(opts.attempts, Some(7));
		assert!(
			matches!(opts.backoff, Some(BackoffStrategy::Custom(ref name)) if name == "webhook-retry")
		);
	}

	#[test]
	fn retry_backoff_follows_the_schedule() {
		let ms = |made| webhook_retry_backoff(made, "webhook-retry").as_millis() as u64;
		assert_eq!(
			(1..=7).map(ms).collect::<Vec<_>>(),
			[
				5_000, 300_000, 1_800_000, 7_200_000, 18_000_000, 36_000_000, 36_000_000
			]
		);
		assert_eq!(webhook_retry_backoff(1, "other"), Duration::ZERO);
	}
}
