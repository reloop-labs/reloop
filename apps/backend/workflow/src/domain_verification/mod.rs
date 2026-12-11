//! Background domain DNS verification on `workflow-queue`, shared with the
//! TS worker during cutover: job name `verify-domain`, job id
//! `verify-domain-<domainId>`, data `{workflowId, organizationId, type,
//! payload}`, custom backoff `domain-verify` (see [`schedule`]).
//!
//! | Module | What it does | TypeScript original |
//! | --- | --- | --- |
//! | [`handler`] | One verification run | `handlers/domain-verification.handler.ts` |
//! | [`schedule`] | Check times and the `domain-verify` backoff | `queues/domain-verify-schedule.ts` |
//! | [`dns`] | Record checks (zone nameservers + recursive) | `@reloop/dns/verify-records`, `authoritative` |
//! | [`dbl`] | Spamhaus DBL sending block | `@reloop/db/spamhaus-dbl` |
//! | [`store`] | SQL, ownership transfer | drizzle, `@reloop/db/domain-ownership` |
//! | [`psl`] | Registrable domains (tldts) | `tldts` |

pub mod dbl;
pub mod dns;
pub mod handler;
pub mod psl;
pub mod schedule;
pub mod store;
#[cfg(test)]
mod tests;

use std::{future::Future, sync::Arc, time::Duration};

use redis::AsyncCommands;
use reloop_service::{
	bus::Bus,
	jobs::{
		self, BackoffStrategy, HandlerError, Job, JobOptions, Queue, RedisConnection, Retention,
		WorkerConfig, WorkerHandle,
	},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
	sync::{Mutex, OnceCell},
	task::JoinHandle,
};

use self::{
	handler::{VerifyDeps, VerifyError},
	schedule::{
		DOMAIN_VERIFY_BACKOFF_TYPE, DOMAIN_VERIFY_INITIAL_DELAY_MS, domain_verify_attempts,
		domain_verify_backoff_delay,
	},
};
use crate::state::AppState;

pub const WORKFLOW_QUEUE: &str = "workflow-queue";
pub const VERIFY_DOMAIN_JOB: &str = "verify-domain";
/// `domain.dns_reverification.requested` (no queue group: every replica
/// gets it; the job id dedupes).
pub const DOMAIN_DNS_REVERIFICATION_REQUESTED: &str = "domain.dns_reverification.requested";
/// TS worker `concurrency: 5`.
pub const WORKER_CONCURRENCY: usize = 5;
/// `workflow-queue`'s `defaultJobOptions` `removeOnComplete: {count: 100}`,
/// `removeOnFail: {count: 200}`.
pub const RETENTION: Retention = Retention {
	completed: Some(100),
	failed: Some(200),
};

/// `verify-domain-<domainId>`.
pub fn job_id(domain_id: &str) -> String {
	format!("verify-domain-{domain_id}")
}

/// Ids we put into a job id and a Redis key.
pub fn is_plausible_id(id: &str) -> bool {
	(1..=128).contains(&id.len())
		&& id
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `WorkflowJobData` for a verify-domain job.
pub fn job_data(domain_id: &str, organization_id: &str, domain: &str) -> Value {
	json!({
		"workflowId": domain_id,
		"organizationId": organization_id,
		"type": VERIFY_DOMAIN_JOB,
		"payload": { "domain": domain },
	})
}

/// The opts the TS subscriber passes, merged with `workflow-queue`'s
/// `defaultJobOptions` retention as Node's `Queue.add` does.
pub fn job_options(domain_id: &str) -> JobOptions {
	JobOptions {
		job_id: Some(job_id(domain_id)),
		delay: Some(DOMAIN_VERIFY_INITIAL_DELAY_MS),
		attempts: Some(domain_verify_attempts()),
		backoff: Some(BackoffStrategy::Custom(
			DOMAIN_VERIFY_BACKOFF_TYPE.to_string(),
		)),
		remove_on_complete: Some(jobs::keep(100)),
		remove_on_fail: Some(jobs::keep(200)),
		..JobOptions::default()
	}
}

/// The worker's backoff: the schedule for `domain-verify`, 0 otherwise
/// (the TS strategy's default).
pub fn backoff(attempts_made: u32, kind: &str) -> Duration {
	if kind == DOMAIN_VERIFY_BACKOFF_TYPE {
		domain_verify_backoff_delay(attempts_made)
	} else {
		Duration::ZERO
	}
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReverificationRequested {
	pub domain_id: String,
	pub organization_id: String,
	#[serde(default)]
	pub domain: Option<String>,
}

/// `workflow-queue`, opened on first use.
pub struct VerifyQueue {
	conn: RedisConnection,
	prefix: String,
	queue: OnceCell<Queue<Value>>,
	redis: OnceCell<redis::aio::MultiplexedConnection>,
}

impl VerifyQueue {
	pub fn new(conn: RedisConnection, prefix: &str) -> Self {
		Self {
			conn,
			prefix: prefix.to_string(),
			queue: OnceCell::new(),
			redis: OnceCell::new(),
		}
	}

	async fn queue(&self) -> anyhow::Result<&Queue<Value>> {
		Ok(self
			.queue
			.get_or_try_init(|| jobs::open_queue_in(&self.conn, &self.prefix, WORKFLOW_QUEUE))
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

	fn key(&self, suffix: &str) -> String {
		format!("{}:{WORKFLOW_QUEUE}:{suffix}", self.prefix)
	}

	/// The loader's reverification handler: an active job is left to finish
	/// (it re-reads settings from the database); any other job for the
	/// domain is replaced so the schedule restarts.
	pub async fn request(
		&self,
		payload: &ReverificationRequested,
	) -> anyhow::Result<RequestOutcome> {
		let id = job_id(&payload.domain_id);
		let mut redis = self.redis().await?;
		let exists: bool = redis.exists(self.key(&id)).await?;
		if exists {
			let active: Option<i64> = redis::cmd("LPOS")
				.arg(self.key("active"))
				.arg(&id)
				.query_async(&mut redis)
				.await?;
			if active.is_some() {
				return Ok(RequestOutcome::AlreadyRunning);
			}
			self.queue().await?.remove(&id).await?;
		}
		self.queue()
			.await?
			.add(
				VERIFY_DOMAIN_JOB,
				job_data(
					&payload.domain_id,
					&payload.organization_id,
					payload.domain.as_deref().unwrap_or_default(),
				),
				Some(job_options(&payload.domain_id)),
			)
			.await?;
		Ok(if exists {
			RequestOutcome::Replaced
		} else {
			RequestOutcome::Queued
		})
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestOutcome {
	Queued,
	Replaced,
	AlreadyRunning,
}

/// Runs one `workflow-queue` job. Only `verify-domain` does anything;
/// legacy `deliver-webhook` jobs and unknown types are logged and dropped
/// (completed), as in TS.
pub async fn run_job(
	deps: &VerifyDeps,
	data: &Value,
	attempts_made: u32,
	attempts: Option<u32>,
) -> Result<(), HandlerError> {
	let kind = data.get("type").and_then(Value::as_str).unwrap_or_default();
	if kind != VERIFY_DOMAIN_JOB {
		tracing::warn!(kind, "ignoring workflow-queue job of another type");
		return Ok(());
	}
	let (Some(domain_id), Some(organization_id)) = (
		data.get("workflowId").and_then(Value::as_str),
		data.get("organizationId").and_then(Value::as_str),
	) else {
		tracing::warn!("verify-domain job without workflowId/organizationId; dropped");
		return Ok(());
	};
	let is_last_attempt = attempts_made + 1 >= attempts.unwrap_or(1);
	match handler::process(
		deps,
		domain_id,
		organization_id,
		attempts_made == 0,
		is_last_attempt,
	)
	.await
	{
		Ok(outcome) => {
			tracing::info!(domain_id, ?outcome, "domain verification job done");
			Ok(())
		}
		Err(VerifyError::Retry { domain, why }) => {
			tracing::info!(domain_id, why = %why, "domain verification failed; will retry");
			Err(format!("Domain verification failed for {domain}").into())
		}
		Err(error) => Err(Box::new(error)),
	}
}

pub fn worker_config() -> WorkerConfig {
	WorkerConfig {
		concurrency: WORKER_CONCURRENCY,
		retention: RETENTION,
		backoff_strategy: Some(jobs::backoff_strategy(|attempts_made, kind, _error| {
			Some(backoff(attempts_made, kind))
		})),
		..WorkerConfig::default()
	}
}

pub fn verify_deps(state: &AppState) -> VerifyDeps {
	let production = state.config.is_production();
	VerifyDeps {
		db: state.db.clone(),
		bus: state.bus.clone(),
		dns: Arc::new(dns::DnsVerifier::from_env(production)),
		dnsbl: reloop_dns::DnsResolver::dnsbl(std::env::var("DNSBL_RESOLVERS").ok().as_deref()),
		dbl_zone: dbl::dbl_zone(std::env::var("SPAMHAUS_DQS_KEY").ok().as_deref()),
		production,
	}
}

type WorkerSlot = Arc<Mutex<Option<WorkerHandle>>>;

pub struct Handles {
	worker: WorkerSlot,
	starter: JoinHandle<()>,
	subscriber: JoinHandle<()>,
	stopper: JoinHandle<()>,
}

impl Handles {
	/// Stops taking jobs and waits for in-flight checks (bounded by the
	/// worker's shutdown grace), then stops the subscriber.
	pub async fn join(self) {
		self.starter.abort();
		self.stopper.abort();
		if let Some(handle) = self.worker.lock().await.take() {
			handle.shutdown().await;
		}
		self.subscriber.abort();
	}
}

/// Starts the `domain.dns_reverification.requested` subscriber and the
/// `workflow-queue` worker. Never fails: while Redis is down the worker
/// start is retried in the background.
pub fn spawn(state: AppState, shutdown: impl Future<Output = ()> + Send + 'static) -> Handles {
	let conn = RedisConnection::new(state.config.redis_url.clone());
	let queue = Arc::new(VerifyQueue::new(conn.clone(), jobs::PREFIX));
	let subscriber = spawn_subscriber(&state.bus, queue);
	let deps = verify_deps(&state);
	let worker: WorkerSlot = Arc::new(Mutex::new(None));
	let starter = tokio::spawn(start_worker(conn, deps, worker.clone()));
	// The worker also stops on the process-wide shutdown signal; this covers
	// a caller-specific `shutdown`.
	let stopper = tokio::spawn({
		let worker = worker.clone();
		async move {
			shutdown.await;
			if let Some(handle) = worker.lock().await.as_ref() {
				handle.stop();
			}
		}
	});
	Handles {
		worker,
		starter,
		subscriber,
		stopper,
	}
}

fn spawn_subscriber(bus: &Bus, queue: Arc<VerifyQueue>) -> JoinHandle<()> {
	bus.subscribe(
		DOMAIN_DNS_REVERIFICATION_REQUESTED,
		None,
		move |payload: ReverificationRequested| {
			let queue = queue.clone();
			async move {
				if !is_plausible_id(&payload.domain_id)
					|| !is_plausible_id(&payload.organization_id)
				{
					tracing::warn!("domain reverification request with an invalid id; dropped");
					return Ok(());
				}
				let outcome =
					tokio::time::timeout(Duration::from_secs(10), queue.request(&payload))
						.await
						.map_err(|_| anyhow::anyhow!("queueing domain verification timed out"))??;
				tracing::info!(domain_id = %payload.domain_id, ?outcome, "domain verification requested");
				Ok(())
			}
		},
	)
}

const WORKER_RETRY_MIN: Duration = Duration::from_secs(1);
const WORKER_RETRY_MAX: Duration = Duration::from_secs(30);

async fn start_worker(conn: RedisConnection, deps: VerifyDeps, slot: WorkerSlot) {
	let mut backoff = WORKER_RETRY_MIN;
	loop {
		let deps_for_jobs = deps.clone();
		let started = jobs::spawn_worker(
			&conn,
			WORKFLOW_QUEUE,
			worker_config(),
			move |job: Job, data: Value, _cancel| {
				let deps = deps_for_jobs.clone();
				async move { run_job(&deps, &data, job.attempts_made(), job.opts().attempts).await }
			},
		)
		.await;
		match started {
			Ok(handle) => {
				*slot.lock().await = Some(handle);
				return;
			}
			Err(error) => {
				tracing::warn!(error = %error, retry_in_ms = backoff.as_millis() as u64, "workflow-queue worker failed to start");
				tokio::time::sleep(backoff).await;
				backoff = (backoff * 2).min(WORKER_RETRY_MAX);
			}
		}
	}
}
