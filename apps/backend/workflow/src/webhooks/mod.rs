//! Platform webhooks: dispatch (bus events → `webhook_event` + one
//! `webhook_delivery` per subscribed endpoint) and delivery (the
//! `deliver-webhook` BullMQ job: one signed POST through the SSRF-pinned
//! client, retried on the documented `webhook-retry` schedule).
//!
//! | Module | What it does | TypeScript original |
//! | --- | --- | --- |
//! | [`subscribers`] | Bus events → dispatch, organization checked against the row | `subscribers/webhook.subscriber.ts` |
//! | [`dispatcher`] | Event insert (idempotent), filters, rate-limit hold, delivery rows, enqueue | `lib/webhook-dispatcher.ts` |
//! | [`queue`] | `webhook-delivery-queue`, job name / id / data / opts as TS | `queues/webhook-delivery.queue.ts` |
//! | [`delivery`] | The job: sign, POST, record, auto-disable | `handlers/webhook-delivery.handler.ts` |
//! | [`enqueue`] | `webhook.delivery.enqueue` from other services | `subscribers/webhook-delivery-enqueue.subscriber.ts` |
//! | [`sweeper`] | Queues pending rows whose enqueue was lost | `queues/webhook-delivery.sweeper.ts` |
//! | [`events`] | `envelope.data` builders | `@reloop/webhook-events` |
//! | [`store`] | SQL | drizzle queries |
//!
//! Signing, the SSRF guard, the secret codec, the envelope, the retry
//! schedule and filters all come from `reloop-webhook-delivery`.

pub mod delivery;
pub mod dispatcher;
pub mod enqueue;
pub mod events;
pub mod queue;
pub mod store;
pub mod subscribers;
pub mod sweeper;
#[cfg(test)]
pub(crate) mod tests;

use std::{future::Future, sync::Arc, time::Duration};

use reloop_service::{
	bus::{Bus, events as bus_events},
	cache::Redis,
	jobs::{self, HandlerError, Job, RedisConnection, Retention, WorkerConfig, WorkerHandle},
};
use reloop_webhook_delivery::{
	constants::{WEBHOOK_DELIVERY_QUEUE, WEBHOOK_DISPATCHER_QUEUE_GROUP},
	http::{PinnedClient, PinnedError, PinnedResponse},
	secret::SecretCodec,
};
use serde_json::Value;
use sqlx::PgPool;
use tokio::{sync::Mutex, task::JoinHandle};

use crate::state::AppState;

/// Delivery worker concurrency (TS `concurrency: 10`).
pub const DELIVERY_CONCURRENCY: usize = 10;
/// `removeOnComplete: {count: 500}`, `removeOnFail: {count: 1000}`.
pub const DELIVERY_RETENTION: Retention = Retention {
	completed: Some(500),
	failed: Some(1000),
};

/// How deliveries reach customer endpoints. Production always goes through
/// [`PinnedClient::post_webhook`] (https, public addresses, ports 80/443, no
/// redirects, response cap). Tests may target a local server.
#[derive(Clone, Copy)]
pub struct Transport {
	client: &'static PinnedClient,
	#[cfg(test)]
	local: Option<Duration>,
}

impl Transport {
	pub fn pinned(client: &'static PinnedClient) -> Self {
		Self {
			client,
			#[cfg(test)]
			local: None,
		}
	}

	/// Tests: plain http to loopback on any port, with this deadline.
	#[cfg(test)]
	pub fn local(client: &'static PinnedClient, timeout: Duration) -> Self {
		Self {
			client,
			local: Some(timeout),
		}
	}

	pub async fn post(
		&self,
		url: &str,
		headers: Vec<(String, String)>,
		body: String,
	) -> Result<PinnedResponse, PinnedError> {
		#[cfg(test)]
		if let Some(timeout) = self.local {
			use reloop_webhook_delivery::http::{
				AllowedPorts, Overflow, PinnedRequest, WEBHOOK_RESPONSE_MAX_BYTES,
			};
			return self
				.client
				.request(PinnedRequest {
					headers,
					timeout,
					allow_http: true,
					allow_private: true,
					allowed_ports: AllowedPorts::Any,
					max_bytes: WEBHOOK_RESPONSE_MAX_BYTES,
					on_overflow: Overflow::Truncate,
					..PinnedRequest::post(url, body)
				})
				.await;
		}
		self.client.post_webhook(url, headers, body, None).await
	}
}

/// What dispatch and delivery need, cheap to clone.
#[derive(Clone)]
pub struct Deps {
	pub db: PgPool,
	pub redis: Redis,
	pub bus: Bus,
	pub queue: queue::SharedQueue,
	pub secrets: Arc<SecretCodec>,
	pub http: Transport,
}

impl Deps {
	pub fn from_state(state: &AppState, queue: queue::SharedQueue) -> Self {
		Self {
			db: state.db.clone(),
			redis: state.redis.clone(),
			bus: state.bus.clone(),
			queue,
			secrets: state.secrets.clone(),
			http: Transport::pinned(state.webhook_http),
		}
	}
}

/// Runs one `deliver-webhook` job. `attempts_made` counts earlier attempts;
/// the job is on its last attempt when this one is the `attempts`-th.
pub async fn run_delivery_job(
	deps: &Deps,
	delivery_id: &str,
	attempts_made: u32,
	attempts: Option<u32>,
) -> Result<(), HandlerError> {
	let attempt_number = attempts_made + 1;
	let is_last_attempt = attempt_number >= attempts.unwrap_or(1);
	match delivery::process(deps, delivery_id, attempt_number, is_last_attempt).await {
		Ok(outcome) => {
			tracing::debug!(delivery_id, ?outcome, "webhook delivery job done");
			Ok(())
		}
		Err(delivery::DeliveryError::Retry { why }) => {
			tracing::info!(delivery_id, attempt_number, why = %why, "webhook delivery failed; will retry");
			Err("Webhook delivery failed".into())
		}
		Err(error) => Err(Box::new(error)),
	}
}

/// The delivery worker's settings: TS concurrency and retention, and the
/// `webhook-retry` backoff strategy.
pub fn worker_config() -> WorkerConfig {
	WorkerConfig {
		concurrency: DELIVERY_CONCURRENCY,
		retention: DELIVERY_RETENTION,
		backoff_strategy: Some(jobs::backoff_strategy(|attempts_made, kind, _error| {
			Some(queue::webhook_retry_backoff(attempts_made, kind))
		})),
		..WorkerConfig::default()
	}
}

type WorkerSlot = Arc<Mutex<Option<WorkerHandle>>>;

/// Background tasks of the webhook subsystem.
pub struct Handles {
	worker: WorkerSlot,
	starter: JoinHandle<()>,
	sweeper: JoinHandle<()>,
	subscribers: Vec<JoinHandle<()>>,
}

impl Handles {
	/// Stops taking jobs and waits for in-flight deliveries (bounded by the
	/// worker's shutdown grace), then stops the sweeper and subscribers.
	pub async fn join(self) {
		self.starter.abort();
		if let Some(handle) = self.worker.lock().await.take() {
			handle.shutdown().await;
		}
		self.sweeper.abort();
		for handle in self.subscribers {
			handle.abort();
		}
	}
}

/// Starts the dispatcher subscribers (queue group `webhook-dispatcher`), the
/// `webhook.delivery.enqueue` subscriber, the delivery worker on
/// `webhook-delivery-queue` and the pending-delivery sweeper (until
/// `shutdown` resolves). Never fails: while Redis is down the worker start
/// is retried in the background; NATS subscriptions retry on their own.
pub fn spawn(state: AppState, shutdown: impl Future<Output = ()> + Send + 'static) -> Handles {
	let conn = RedisConnection::new(state.config.redis_url.clone());
	let queue: queue::SharedQueue = Arc::new(queue::BullDeliveryQueue::new(conn.clone()));
	let deps = Deps::from_state(&state, queue);

	let mut subscribers = subscribers::spawn(&deps);
	subscribers.push(spawn_enqueue_subscriber(&deps));

	let worker: WorkerSlot = Arc::new(Mutex::new(None));
	let starter = tokio::spawn(start_worker(conn, deps.clone(), worker.clone()));
	let sweeper = tokio::spawn({
		let deps = deps.clone();
		async move {
			tokio::select! {
				_ = sweeper::run(deps) => {}
				_ = shutdown => {}
			}
		}
	});
	Handles {
		worker,
		starter,
		sweeper,
		subscribers,
	}
}

fn spawn_enqueue_subscriber(deps: &Deps) -> JoinHandle<()> {
	// A stream failure is logged, not fatal: the subscription works on core NATS.
	tokio::spawn({
		let bus = deps.bus.clone();
		async move {
			if let Err(error) = bus
				.ensure_stream(
					enqueue::WEBHOOK_DELIVERY_ENQUEUE_STREAM,
					&[bus_events::WEBHOOK_DELIVERY_ENQUEUE],
				)
				.await
			{
				tracing::error!(
					stream = enqueue::WEBHOOK_DELIVERY_ENQUEUE_STREAM,
					error = format!("{error:#}"),
					"couldn't ensure the webhook delivery enqueue stream"
				);
			}
		}
	});
	let owned = deps.clone();
	deps.bus.subscribe(
		bus_events::WEBHOOK_DELIVERY_ENQUEUE,
		Some(WEBHOOK_DISPATCHER_QUEUE_GROUP),
		move |raw: Value| {
			let deps = owned.clone();
			async move {
				enqueue::handle(&deps, &raw, store::now_ms()).await?;
				Ok(())
			}
		},
	)
}

const WORKER_RETRY_MIN: Duration = Duration::from_secs(1);
const WORKER_RETRY_MAX: Duration = Duration::from_secs(30);

async fn start_worker(conn: RedisConnection, deps: Deps, slot: WorkerSlot) {
	let mut backoff = WORKER_RETRY_MIN;
	loop {
		let deps_for_jobs = deps.clone();
		let started = jobs::spawn_worker(
			&conn,
			WEBHOOK_DELIVERY_QUEUE,
			worker_config(),
			move |job: Job, data: queue::DeliveryJobData, _cancel| {
				let deps = deps_for_jobs.clone();
				async move {
					run_delivery_job(
						&deps,
						&data.delivery_id,
						job.attempts_made(),
						job.opts().attempts,
					)
					.await
				}
			},
		)
		.await;
		match started {
			Ok(handle) => {
				*slot.lock().await = Some(handle);
				return;
			}
			Err(error) => {
				tracing::warn!(error = %error, retry_in_ms = backoff.as_millis() as u64, "webhook delivery worker failed to start");
				tokio::time::sleep(backoff).await;
				backoff = (backoff * 2).min(WORKER_RETRY_MAX);
			}
		}
	}
}
