//! Bus subscriptions: one queue subscription per subject, retried until it
//! exists, with bounded concurrency and a deadline per message.
//!
//! Core NATS has no persistence: while a subject has no subscriber its
//! messages (OTPs included) are simply dropped. So subscribing never gives
//! up, every failure is logged at `error`, and [`Readiness`] tells `/health`
//! to answer 503 until every subject is subscribed. Once subscribed,
//! async-nats re-subscribes by itself after a reconnect; a subscription that
//! ends anyway is opened again.

use std::{
	sync::{
		Arc,
		atomic::{AtomicUsize, Ordering},
	},
	time::Duration,
};

use futures_util::future::BoxFuture;
use reloop_service::bus::Bus;
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;

use crate::{
	config::{HANDLER_TIMEOUT, SUBSCRIBE_RETRY_MAX, SUBSCRIBE_RETRY_MIN, WORKER_CONCURRENCY},
	errors::{Outcome, Skip},
};

type Handler = Arc<dyn Fn(Vec<u8>) -> BoxFuture<'static, ()> + Send + Sync>;

/// A subject, its queue group and what to do with each message.
pub struct Route {
	pub subject: &'static str,
	pub queue: &'static str,
	pub concurrency: usize,
	handler: Handler,
}

impl Route {
	/// `handle` gets each message decoded into `T` (see `models`, every
	/// field optional). A run longer than `timeout` is cancelled and logged,
	/// freeing its slot.
	pub fn new<C, T, F, Fut>(
		subject: &'static str,
		queue: &'static str,
		timeout: Duration,
		ctx: C,
		handle: F,
	) -> Self
	where
		C: Clone + Send + Sync + 'static,
		T: DeserializeOwned + Send + 'static,
		F: Fn(C, T) -> Fut + Send + Sync + 'static,
		Fut: Future<Output = anyhow::Result<Outcome>> + Send + 'static,
	{
		let handle = Arc::new(handle);
		let handler: Handler = Arc::new(move |payload: Vec<u8>| {
			let (ctx, handle) = (ctx.clone(), handle.clone());
			Box::pin(async move {
				// Only a body that is not a JSON object fails here; the
				// payload itself is never logged (it holds addresses and codes).
				let event: T = match serde_json::from_slice(&payload) {
					Ok(event) => event,
					Err(error) => {
						tracing::error!(subject, error = %error, "Bus message is not a JSON object for this event");
						return;
					}
				};
				match tokio::time::timeout(timeout, handle(ctx, event)).await {
					Ok(Ok(Outcome::Sent(recipients))) => {
						tracing::info!(subject, recipients, "System mail sent");
					}
					Ok(Ok(Outcome::Skipped(Skip::Duplicate))) => {
						tracing::debug!(subject, "Duplicate event, skipped");
					}
					Ok(Ok(Outcome::Skipped(reason))) => {
						tracing::warn!(subject, reason = %reason, "Event skipped, no mail sent");
					}
					Ok(Err(error)) => {
						tracing::error!(
							subject,
							error = format!("{error:#}"),
							"Email worker handler failed"
						);
					}
					Err(_) => {
						tracing::error!(
							subject,
							timeout_ms = timeout.as_millis() as u64,
							"Email worker handler timed out"
						);
					}
				}
			})
		});
		Self {
			subject,
			queue,
			concurrency: WORKER_CONCURRENCY,
			handler,
		}
	}

	/// [`Route::new`] with the default deadline.
	pub fn with_default_timeout<C, T, F, Fut>(
		subject: &'static str,
		queue: &'static str,
		ctx: C,
		handle: F,
	) -> Self
	where
		C: Clone + Send + Sync + 'static,
		T: DeserializeOwned + Send + 'static,
		F: Fn(C, T) -> Fut + Send + Sync + 'static,
		Fut: Future<Output = anyhow::Result<Outcome>> + Send + 'static,
	{
		Self::new(subject, queue, HANDLER_TIMEOUT, ctx, handle)
	}

	/// Waits for a free slot (backpressure: the subscription stops reading
	/// while all are busy), then runs the message in its own task.
	async fn dispatch(&self, permits: &Arc<Semaphore>, payload: Vec<u8>) {
		let Ok(permit) = permits.clone().acquire_owned().await else {
			return;
		};
		let run = (self.handler)(payload);
		tokio::spawn(async move {
			let _permit = permit;
			run.await;
		});
	}
}

/// How many subjects are subscribed right now, out of how many.
#[derive(Default)]
pub struct Readiness {
	live: AtomicUsize,
	total: AtomicUsize,
}

impl Readiness {
	/// Every subject has a live subscription.
	pub fn is_ready(&self) -> bool {
		let total = self.total.load(Ordering::SeqCst);
		total > 0 && self.live.load(Ordering::SeqCst) >= total
	}
}

/// Exponential backoff with ±20% jitter (`backoffDelay`).
pub fn backoff(attempt: u32) -> Duration {
	let base = SUBSCRIBE_RETRY_MIN
		.saturating_mul(1 << attempt.min(10))
		.min(SUBSCRIBE_RETRY_MAX);
	base.mul_f64(0.8 + rand_unit() * 0.4)
}

/// A number in [0, 1) without a `rand` dependency: the low bits of a hash
/// of the current time and a counter. Only used for retry jitter.
fn rand_unit() -> f64 {
	use std::hash::{BuildHasher, RandomState};
	static COUNTER: AtomicUsize = AtomicUsize::new(0);
	let hash = RandomState::new().hash_one(COUNTER.fetch_add(1, Ordering::Relaxed));
	(hash % 10_000) as f64 / 10_000.0
}

/// Subscribes every route in the background and returns its readiness.
pub fn start(bus: Bus, routes: Vec<Route>) -> Arc<Readiness> {
	let readiness = Arc::new(Readiness::default());
	readiness.total.store(routes.len(), Ordering::SeqCst);
	for route in routes {
		tokio::spawn(run(bus.clone(), route, readiness.clone()));
	}
	readiness
}

async fn run(bus: Bus, route: Route, readiness: Arc<Readiness>) {
	let permits = Arc::new(Semaphore::new(route.concurrency));
	let mut attempt = 0;
	loop {
		match bus
			.queue_subscribe_subject(route.subject, route.queue)
			.await
		{
			Ok(mut subscription) => {
				readiness.live.fetch_add(1, Ordering::SeqCst);
				if attempt > 0 {
					tracing::info!(
						subject = route.subject,
						attempt,
						"Email bus subscriber recovered"
					);
				}
				tracing::info!(
					subject = route.subject,
					queue = route.queue,
					"NATS subscribed"
				);
				attempt = 0;
				while let Some(message) = subscription.next_message().await {
					route.dispatch(&permits, message.payload.to_vec()).await;
				}
				readiness.live.fetch_sub(1, Ordering::SeqCst);
				tracing::error!(
					subject = route.subject,
					"NATS subscription ended; system mail for it is being dropped until it is back"
				);
			}
			Err(error) => {
				tracing::error!(
					subject = route.subject,
					queue = route.queue,
					attempt = attempt + 1,
					error = format!("{error:#}"),
					"Email service is NOT subscribed to the bus; system mail (OTPs, invites) is being dropped. Retrying."
				);
			}
		}
		tokio::time::sleep(backoff(attempt)).await;
		attempt += 1;
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Mutex;

	use serde::Deserialize;

	use super::*;

	#[derive(Deserialize)]
	struct Msg {
		otp: String,
	}

	#[tokio::test]
	async fn one_hung_message_does_not_block_the_next_one() {
		let handled = Arc::new(Mutex::new(Vec::<String>::new()));
		let mut route = Route::new(
			"otp.requested",
			"auth-email-worker",
			Duration::from_millis(50),
			handled.clone(),
			|handled: Arc<Mutex<Vec<String>>>, msg: Msg| async move {
				if msg.otp == "hang" {
					std::future::pending::<()>().await;
				}
				handled.lock().unwrap().push(msg.otp);
				Ok(Outcome::Sent(1))
			},
		);
		route.concurrency = 2;
		let permits = Arc::new(Semaphore::new(route.concurrency));
		let msg = |otp: &str| format!(r#"{{"otp":"{otp}"}}"#).into_bytes();

		route.dispatch(&permits, msg("hang")).await;
		route.dispatch(&permits, msg("123456")).await;
		tokio::time::sleep(Duration::from_millis(10)).await;
		assert_eq!(*handled.lock().unwrap(), ["123456"]);

		// Both slots busy with hung runs: the third waits until one times out.
		route.dispatch(&permits, msg("hang")).await;
		route.dispatch(&permits, msg("hang")).await;
		route.dispatch(&permits, msg("654321")).await;
		tokio::time::sleep(Duration::from_millis(20)).await;
		assert_eq!(*handled.lock().unwrap(), ["123456", "654321"]);
		assert_eq!(permits.available_permits(), 1);
	}

	#[tokio::test]
	async fn bad_bodies_are_dropped_without_stopping_the_route() {
		let handled = Arc::new(Mutex::new(0));
		let route = Route::with_default_timeout(
			"user.created",
			"auth-email-worker",
			handled.clone(),
			|handled: Arc<Mutex<i32>>, _: Msg| async move {
				*handled.lock().unwrap() += 1;
				Ok(Outcome::Sent(1))
			},
		);
		let permits = Arc::new(Semaphore::new(1));
		route.dispatch(&permits, b"not json".to_vec()).await;
		route.dispatch(&permits, br#"{"otp":"1"}"#.to_vec()).await;
		tokio::time::sleep(Duration::from_millis(10)).await;
		assert_eq!(*handled.lock().unwrap(), 1);
	}

	#[test]
	fn backoff_grows_to_a_cap() {
		let first = backoff(0);
		assert!(first >= Duration::from_millis(800) && first <= Duration::from_millis(1200));
		assert!(backoff(20) <= SUBSCRIBE_RETRY_MAX.mul_f64(1.2));
		assert!(backoff(20) >= SUBSCRIBE_RETRY_MAX.mul_f64(0.8));
	}

	#[tokio::test]
	async fn not_ready_while_nats_is_down() {
		let readiness = start(
			Bus::new("nats://127.0.0.1:1"),
			vec![Route::with_default_timeout(
				"user.created",
				"auth-email-worker",
				(),
				|_: (), _: Msg| async { Ok(Outcome::Sent(1)) },
			)],
		);
		tokio::time::sleep(Duration::from_millis(200)).await;
		assert!(!readiness.is_ready());
	}
}
