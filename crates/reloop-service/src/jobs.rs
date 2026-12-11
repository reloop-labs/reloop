//! BullMQ queues and workers through the official Rust client
//! (`bullmq-official`, imported as `bullmq`), which runs the same Lua scripts
//! and Redis layout as Node BullMQ. A Rust service shares queues with the
//! Node services (`bullmq` 5.74.1): same keys (`bull:<queue>:…`), same job
//! hashes, either side may produce or consume. Interop is checked both ways
//! by `tests/bullmq_interop.rs` against the real Node package.
//!
//! What this wrapper adds over the crate:
//!
//! - [`RedisConnection`] from `REDIS_URL` with the TS default, and the `bull`
//!   prefix the TS services use ([`PREFIX`]).
//! - [`Queue<T>`]: the crate's queue with typed job data and Node's
//!   `add(name, data, opts)` call shape.
//! - [`spawn_worker`]: typed job data, concurrency, lock/stall settings, an
//!   optional custom backoff strategy (Node's `settings.backoffStrategy`,
//!   e.g. workflow's `webhook-retry`), fallback [`Retention`], graceful
//!   shutdown on [`crate::shutdown`] with a bounded grace, and draining of
//!   the worker's event channel (unbounded in the crate, so it must be read).
//! - [`exponential`] and [`keep`]: Node's `{type: "exponential", delay}` and
//!   `{count: N}` written exactly as Node writes them.
//!
//! Retention is native: a job's own `removeOnComplete` / `removeOnFail`
//! (what TS producers write, and what Rust producers should write too) is
//! applied by `moveToFinished`; [`WorkerConfig::retention`] covers jobs that
//! carry none, as Node's worker-level options do.
//!
//! A job whose backoff type is neither `fixed` nor `exponential` is retried
//! through the worker's [`WorkerConfig::backoff_strategy`]. Without one it
//! fails on its first error (Node throws "Unknown backoff strategy"; the
//! crate alone would retry it at once, in a loop, until attempts run out).

use std::{
	error::Error, future::Future, marker::PhantomData, ops::Deref, sync::Arc, time::Duration,
};

pub use bullmq::{
	self, BackoffStrategyFn, Job, JobOptions, JobState,
	options::RedisConnectionOptions,
	types::{BackoffStrategy, KeepJobs, RemoveOnFinish},
	worker::CancellationToken,
};
use bullmq::{QueueOptions, Worker, WorkerOptions, worker::WorkerEvent};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::config;

/// Key prefix of every BullMQ queue (`bull:<queue>:…`), as in the TS.
pub const PREFIX: &str = "bull";

/// The crate's error. A handler may return one (boxed) to steer the worker:
/// `Unrecoverable` fails without retries, `RateLimited` puts the job back
/// without using an attempt.
pub type BullmqError = bullmq::Error;
pub type BullmqResult<T> = bullmq::Result<T>;

/// The error a handler returns: retried while attempts remain, then failed.
pub type HandlerError = Box<dyn Error + Send + Sync>;

/// `REDIS_URL`, defaulting like the TS services.
pub fn redis_url() -> String {
	config::env_or("REDIS_URL", "redis://:reloop123@localhost:6379")
}

/// A connection config for [`redis_url`].
pub fn connection() -> RedisConnection {
	RedisConnection::new(redis_url())
}

/// Where the queues live. Cheap to clone; every [`Queue`] and worker opened
/// from it gets its own reconnecting connection.
#[derive(Clone)]
pub struct RedisConnection {
	url: Arc<str>,
}

impl RedisConnection {
	pub fn new(url: impl Into<String>) -> Self {
		Self {
			url: Arc::from(url.into()),
		}
	}

	/// The Redis URL (contains the password: never log it).
	pub fn url(&self) -> &str {
		&self.url
	}

	/// The crate's connection options for this URL.
	pub fn options(&self) -> RedisConnectionOptions {
		RedisConnectionOptions::new().url(self.url.to_string())
	}
}

impl std::fmt::Debug for RedisConnection {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		// The crate's Debug redacts the userinfo.
		f.debug_tuple("RedisConnection")
			.field(&self.options())
			.finish()
	}
}

/// A queue whose job data is `T` (use `Value` for untyped). Everything the
/// crate's [`bullmq::Queue`] offers is reachable through `Deref`.
pub struct Queue<T = Value> {
	inner: bullmq::Queue,
	_data: PhantomData<fn(T)>,
}

impl<T> Clone for Queue<T> {
	fn clone(&self) -> Self {
		Self {
			inner: self.inner.clone(),
			_data: PhantomData,
		}
	}
}

impl<T> Deref for Queue<T> {
	type Target = bullmq::Queue;

	fn deref(&self) -> &bullmq::Queue {
		&self.inner
	}
}

impl<T: Serialize> Queue<T> {
	/// Node's `queue.add(name, data, opts)`. With a `jobId` that already
	/// exists the existing job is kept and returned (BullMQ's dedup by id).
	pub async fn add(&self, name: &str, data: T, opts: Option<JobOptions>) -> BullmqResult<Job> {
		let add = self.inner.add(name, data);
		match opts {
			Some(opts) => add.options(opts).await,
			None => add.await,
		}
	}

	/// Deletes every key of the queue, pausing it first when `force`.
	pub async fn obliterate(&self, force: bool) -> BullmqResult<()> {
		self.inner.obliterate(force, 1000).await
	}

	/// The crate's queue.
	pub fn inner(&self) -> &bullmq::Queue {
		&self.inner
	}
}

/// Opens queue `name` (prefix [`PREFIX`]) with job data `T`.
pub async fn open_queue<T>(conn: &RedisConnection, name: &str) -> BullmqResult<Queue<T>>
where
	T: Serialize,
{
	open_queue_in(conn, PREFIX, name).await
}

/// [`open_queue`] under another key prefix (tests; services keep `bull`).
pub async fn open_queue_in<T>(
	conn: &RedisConnection,
	prefix: &str,
	name: &str,
) -> BullmqResult<Queue<T>>
where
	T: Serialize,
{
	let opts = QueueOptions::new()
		.connection(conn.options())
		.prefix(prefix);
	Ok(Queue {
		inner: bullmq::Queue::with_options(name, opts).await?,
		_data: PhantomData,
	})
}

fn millis(duration: Duration) -> u64 {
	u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// BullMQ's `{type: "exponential", delay: base}`: `base × 2^(attempt − 1)`,
/// uncapped, identical in Node and Rust workers.
pub fn exponential(base: Duration) -> BackoffStrategy {
	BackoffStrategy::Exponential(millis(base))
}

/// BullMQ's `removeOnComplete` / `removeOnFail: {count}`: keep the newest
/// `count` finished jobs. Serializes as `{"count":N}`, like Node.
pub fn keep(count: usize) -> RemoveOnFinish {
	RemoveOnFinish::Options(KeepJobs {
		age: None,
		count: Some(count),
		limit: None,
	})
}

/// A [`BackoffStrategyFn`] from a plain function of `(attempts_made, type,
/// error)`, where `attempts_made` counts the attempt that just failed (1 on
/// the first failure, as Node passes it). `None` fails the job (Node's `-1`).
pub fn backoff_strategy<F>(f: F) -> BackoffStrategyFn
where
	F: Fn(u32, &str, &str) -> Option<Duration> + Send + Sync + 'static,
{
	Arc::new(move |attempts, kind, error, _data| {
		let delay =
			f(attempts, kind, error).map_or(-1, |d| i64::try_from(millis(d)).unwrap_or(i64::MAX));
		Box::pin(async move { delay })
	})
}

/// How many finished jobs to keep, newest first: BullMQ's
/// `removeOnComplete: {count}` / `removeOnFail: {count}` for jobs that carry
/// none of their own. `None` keeps all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
	pub completed: Option<u64>,
	pub failed: Option<u64>,
}

impl Default for Retention {
	/// campaigns' `removeOnComplete: {count: 200}, removeOnFail: {count: 500}`.
	fn default() -> Self {
		Self {
			completed: Some(200),
			failed: Some(500),
		}
	}
}

/// Worker settings. `Default` is campaigns' worker: concurrency 3 and
/// BullMQ's defaults (30 s lock, 30 s stall check, 1 stall allowed).
#[derive(Clone)]
pub struct WorkerConfig {
	pub concurrency: usize,
	pub lock_duration: Duration,
	pub stalled_interval: Duration,
	pub max_stalled_count: u32,
	/// On shutdown, how long in-flight jobs get to finish. Jobs still
	/// running after it are abandoned: their locks expire and the stall
	/// check of a live worker puts them back in wait (counted as a stall).
	pub shutdown_grace: Duration,
	/// For jobs without their own `removeOnComplete` / `removeOnFail`.
	pub retention: Retention,
	/// Stop when [`crate::shutdown`] fires (default true).
	pub stop_on_shutdown_signal: bool,
	/// Key prefix; keep [`PREFIX`] outside tests.
	pub prefix: String,
	/// Delay for backoff types other than `fixed` / `exponential` (see
	/// [`backoff_strategy`]); `None` fails such jobs on their first error.
	pub backoff_strategy: Option<BackoffStrategyFn>,
}

impl std::fmt::Debug for WorkerConfig {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("WorkerConfig")
			.field("concurrency", &self.concurrency)
			.field("lock_duration", &self.lock_duration)
			.field("stalled_interval", &self.stalled_interval)
			.field("max_stalled_count", &self.max_stalled_count)
			.field("shutdown_grace", &self.shutdown_grace)
			.field("retention", &self.retention)
			.field("prefix", &self.prefix)
			.field("backoff_strategy", &self.backoff_strategy.is_some())
			.finish_non_exhaustive()
	}
}

impl Default for WorkerConfig {
	fn default() -> Self {
		Self {
			concurrency: 3,
			lock_duration: Duration::from_secs(30),
			stalled_interval: Duration::from_secs(30),
			max_stalled_count: 1,
			shutdown_grace: Duration::from_secs(25),
			retention: Retention::default(),
			stop_on_shutdown_signal: true,
			prefix: PREFIX.to_string(),
			backoff_strategy: None,
		}
	}
}

/// A running worker. Dropping it does not stop it: call [`Self::shutdown`],
/// or let [`crate::shutdown`] fire and then [`Self::join`].
pub struct WorkerHandle {
	stop: tokio::sync::watch::Sender<bool>,
	supervisor: tokio::task::JoinHandle<()>,
}

impl WorkerHandle {
	/// Stops fetching jobs; in-flight ones get the shutdown grace.
	pub fn stop(&self) {
		self.stop.send_replace(true);
	}

	/// Waits until the worker has stopped (in-flight jobs finished, or the
	/// grace ran out).
	pub async fn join(self) {
		if let Err(error) = self.supervisor.await {
			tracing::error!(error = %error, "job worker supervisor panicked");
		}
	}

	/// [`Self::stop`], then [`Self::join`].
	pub async fn shutdown(self) {
		self.stop();
		self.join().await;
	}
}

/// Maps a handler error onto the crate's: a boxed [`BullmqError`] passes
/// through (so `Unrecoverable` / `RateLimited` keep their meaning), anything
/// else is a retryable failure with the error's text as `failedReason`.
fn to_bullmq_error(error: HandlerError) -> BullmqError {
	match error.downcast::<BullmqError>() {
		Ok(error) => *error,
		Err(error) => BullmqError::ProcessingError(error.to_string()),
	}
}

/// Runs `handler` for every job of `queue`, `config.concurrency` at a time.
/// The handler gets the job, its data decoded as `T` and a token cancelled
/// by the crate's `cancel_job`. A handler error retries the job per its
/// `attempts` and `backoff`, then fails it; data that does not decode as
/// `T` fails the job at once. Failures are logged with ids only, never data.
/// Stops on [`crate::shutdown`] (unless disabled) or [`WorkerHandle::stop`].
pub async fn spawn_worker<T, F, Fut>(
	conn: &RedisConnection,
	queue: &str,
	config: WorkerConfig,
	handler: F,
) -> BullmqResult<WorkerHandle>
where
	T: DeserializeOwned + Send + 'static,
	F: Fn(Job, T, CancellationToken) -> Fut + Send + Sync + 'static,
	Fut: Future<Output = Result<(), HandlerError>> + Send + 'static,
{
	let name: Arc<str> = Arc::from(queue);
	let handler = Arc::new(handler);
	let processor = {
		let name = name.clone();
		move |job: Job, token: CancellationToken| {
			let handler = handler.clone();
			let name = name.clone();
			async move {
				let data = match T::deserialize(job.data()) {
					Ok(data) => data,
					Err(error) => {
						tracing::error!(
							queue = %name, job_id = %job.id(), job = %job.name(), error = %error,
							"job data does not decode; failed without retries"
						);
						return Err(BullmqError::Unrecoverable(format!(
							"job data does not decode: {error}"
						)));
					}
				};
				handler(job, data, token)
					.await
					.map(|()| Value::Null)
					.map_err(to_bullmq_error)
			}
		}
	};

	let backoff = config.backoff_strategy.clone().unwrap_or_else(|| {
		let name = name.clone();
		backoff_strategy(move |_, kind, _| {
			tracing::warn!(
				queue = %name, backoff = kind,
				"job has a custom backoff type but the worker has no strategy; failed"
			);
			None
		})
	});
	let mut options = WorkerOptions::new()
		.connection(conn.options())
		.prefix(config.prefix.as_str())
		.concurrency(config.concurrency.max(1))
		.lock_duration(config.lock_duration)
		.stalled_interval(config.stalled_interval)
		.max_stalled_count(config.max_stalled_count)
		.backoff_strategy(backoff);
	if let Some(count) = config.retention.completed {
		options = options.remove_on_complete(keep(usize::try_from(count).unwrap_or(usize::MAX)));
	}
	if let Some(count) = config.retention.failed {
		options = options.remove_on_fail(keep(usize::try_from(count).unwrap_or(usize::MAX)));
	}
	let worker = Arc::new(Worker::with_options(queue, processor, options).await?);
	tracing::info!(queue = %name, concurrency = config.concurrency, "job worker started");

	// The crate's event channel is unbounded: read it or it grows forever.
	let events = tokio::spawn({
		let (worker, name) = (worker.clone(), name.clone());
		async move {
			while let Some(event) = worker.next_event().await {
				match event {
					WorkerEvent::Failed { job_id, error } => {
						tracing::warn!(queue = %name, job_id, error, "job attempt failed")
					}
					WorkerEvent::Stalled { job_id } => {
						tracing::warn!(queue = %name, job_id, "job stalled")
					}
					WorkerEvent::Error(error) => {
						tracing::error!(queue = %name, error, "job worker error")
					}
					WorkerEvent::Closed => break,
					_ => {}
				}
			}
		}
	});

	let (stop, mut stopped) = tokio::sync::watch::channel(false);
	let on_signal = config.stop_on_shutdown_signal;
	let grace = config.shutdown_grace;
	let supervisor = tokio::spawn(async move {
		tokio::select! {
			_ = stopped.wait_for(|stop| *stop) => {}
			_ = crate::shutdown::wait(), if on_signal => {}
		}
		let close = worker.close(millis(grace)).await;
		let abandoned = worker.active_count().await;
		match close {
			Ok(()) if abandoned == 0 => tracing::info!(queue = %name, "job worker stopped"),
			Ok(()) => tracing::warn!(
				queue = %name, abandoned,
				"jobs still running after the shutdown grace; the stall check recovers them"
			),
			Err(error) => {
				tracing::error!(queue = %name, error = %error, "job worker ended with an error")
			}
		}
		if tokio::time::timeout(Duration::from_secs(1), events)
			.await
			.is_err()
		{
			tracing::debug!(queue = %name, "job worker events not drained");
		}
	});
	Ok(WorkerHandle { stop, supervisor })
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn exponential_and_keep_are_written_like_node() {
		assert_eq!(
			serde_json::to_string(&exponential(Duration::from_secs(2))).unwrap(),
			r#"{"type":"exponential","delay":2000}"#
		);
		assert_eq!(
			serde_json::to_string(&keep(200)).unwrap(),
			r#"{"count":200}"#
		);
	}

	#[test]
	fn node_written_opts_decode() {
		for raw in [
			r#"{"delay":60000,"removeOnFail":{"count":500},"jobId":"campaign-start-cmp_1","removeOnComplete":{"count":200},"backoff":{"delay":2000,"type":"exponential"},"attempts":5}"#,
			r#"{"removeOnFail":{"count":1000},"jobId":"whd_1","removeOnComplete":{"count":500},"backoff":{"type":"webhook-retry"},"attempts":7}"#,
		] {
			let opts: JobOptions = serde_json::from_str(raw).unwrap();
			assert!(opts.backoff.is_some());
			assert!(matches!(
				opts.remove_on_complete,
				Some(RemoveOnFinish::Options(KeepJobs { count: Some(_), .. }))
			));
		}
	}

	#[tokio::test]
	async fn backoff_strategy_maps_none_to_fail() {
		let strategy = backoff_strategy(|attempts, kind, _| {
			(kind == "webhook-retry").then(|| Duration::from_millis(u64::from(attempts) * 10))
		});
		assert_eq!(strategy(3, "webhook-retry", "boom", &Value::Null).await, 30);
		assert_eq!(strategy(3, "other", "boom", &Value::Null).await, -1);
	}

	#[test]
	fn handler_errors_keep_bullmq_meaning() {
		let rate: HandlerError = Box::new(BullmqError::RateLimited { delay_ms: 5 });
		assert!(matches!(
			to_bullmq_error(rate),
			BullmqError::RateLimited { delay_ms: 5 }
		));
		let plain: HandlerError = "endpoint down".into();
		assert!(matches!(
			to_bullmq_error(plain),
			BullmqError::ProcessingError(ref m) if m == "endpoint down"
		));
	}
}
