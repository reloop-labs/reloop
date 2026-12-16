//! NATS client wire-compatible with `@reloop/bus` (`MessageBus`): core NATS
//! publish and subscribe, subject = event name, body = the payload's JSON,
//! and a `Nats-Msg-Id` header when a message id is given, so Bun and Rust
//! services read each other's events unchanged. [`Bus::ensure_stream`]
//! declares the JetStream streams some consumers read from, and
//! [`Bus::subscribe_subject`] / [`Bus::first_message`] cover subjects only
//! known at runtime.

use std::{sync::Arc, time::Duration};

mod dynamic;

use anyhow::Context;
use async_nats::jetstream::{
	self, ErrorCode,
	context::{CreateStreamErrorKind, GetStreamErrorKind},
};
use futures_util::StreamExt;
use serde::{Serialize, de::DeserializeOwned};
use tokio::{
	sync::{OnceCell, Semaphore, oneshot},
	task::JoinHandle,
};

pub use self::dynamic::{Subscription, is_valid_subject_token};

/// Connecting, flushing and publishing are all bounded by this, so a NATS
/// outage costs a request at most a couple of seconds.
const NATS_TIMEOUT: Duration = Duration::from_secs(2);

/// Event names from `packages/bus/src/events.ts` (`BusEvent`). Add one here,
/// spelled exactly as in TypeScript, when a Rust service starts using it.
pub mod events {
	pub const ABUSE_SUSPECTED: &str = "abuse.suspected";
	pub const API_KEY_CREATED: &str = "api_key.created";
	pub const API_KEY_DELETED: &str = "api_key.deleted";
	pub const API_KEY_DISABLED: &str = "api_key.disabled";
	pub const API_KEY_ENABLED: &str = "api_key.enabled";
	pub const API_KEY_ROTATED: &str = "api_key.rotated";
	pub const API_KEY_UPDATED: &str = "api_key.updated";
	pub const CONTACT_AUTO_CREATED: &str = "contact.auto_created";
	pub const CONTACT_BLOCKED: &str = "contact.blocked";
	pub const CONTACT_CREATED: &str = "contact.created";
	pub const CONTACT_DELETED: &str = "contact.deleted";
	pub const CONTACT_DELIVERABILITY_UPDATED: &str = "contact.deliverability_updated";
	pub const CONTACT_EXPORT_READY: &str = "contact.export_ready";
	pub const CONTACT_GROUP_CREATED: &str = "contact.group.created";
	pub const CONTACT_GROUP_DELETED: &str = "contact.group.deleted";
	pub const CONTACT_GROUP_UPDATED: &str = "contact.group.updated";
	pub const CONTACT_SUBSCRIBED: &str = "contact.subscribed";
	pub const CONTACT_UNSUBSCRIBED: &str = "contact.unsubscribed";
	pub const CONTACT_UPDATED: &str = "contact.updated";
	pub const DEDICATED_IP_OWNER_NOTIFIED: &str = "sending_ip.dedicated.owner_notified";
	pub const DNS_CONFIG_REQUESTED: &str = "dns_config.requested";
	pub const DOMAIN_CREATED: &str = "domain.created";
	pub const DOMAIN_DELETED: &str = "domain.deleted";
	pub const DOMAIN_DNS_REVERIFICATION_REQUESTED: &str = "domain.dns_reverification.requested";
	pub const DOMAIN_UNDELETED: &str = "domain.undelete";
	pub const DOMAIN_UPDATED: &str = "domain.updated";
	pub const DOMAIN_VERIFIED: &str = "domain.verified";
	pub const EMAIL_CLICKED: &str = "email.clicked";
	pub const EMAIL_FAILED: &str = "email.failed";
	pub const EMAIL_OPENED: &str = "email.opened";
	pub const EMAIL_SCHEDULED: &str = "email.scheduled";
	pub const EMAIL_SENT: &str = "email.sent";
	pub const INBOUND_EMAIL_RECEIVED: &str = "inbox.inbound_received";
	pub const KUMOMTA_EVENT: &str = "kumomta.event";
	pub const LOG_CREATED: &str = "log.created";
	pub const MAILBOX_CREATED: &str = "mailbox.created";
	pub const MAILBOX_DELETED: &str = "mailbox.deleted";
	pub const ORGANIZATION_CREATED: &str = "organization.created";
	pub const ORGANIZATION_RESTRICTED: &str = "organization.restricted";
	pub const ORGANIZATION_UNRESTRICTED: &str = "organization.unrestricted";
	pub const QUOTA_EXCEEDED: &str = "quota.exceeded";
	pub const QUOTA_WARNING: &str = "quota.warning";
	pub const REPUTATION_NOTICE: &str = "reputation.notice";
	pub const STARTUP_APPLICATION_APPROVED: &str = "startup.application.approved";
	pub const USAGE_UPDATED: &str = "usage.updated";
	pub const USER_CREATED: &str = "user.created";
	pub const WEBHOOK_DELIVERY_ENQUEUE: &str = "webhook.delivery.enqueue";
	pub const WEBHOOK_TRIGGERED: &str = "webhook.triggered";
}

/// One lazily opened NATS connection shared by the service, like
/// [`crate::cache::Redis`]: the service boots even when NATS is down, and a
/// failed connect is retried on the next use.
#[derive(Clone)]
pub struct Bus {
	url: Arc<str>,
	client: Arc<OnceCell<async_nats::Client>>,
}

impl Bus {
	pub fn new(url: &str) -> Self {
		Self {
			url: Arc::from(url),
			client: Arc::new(OnceCell::new()),
		}
	}

	async fn client(&self) -> anyhow::Result<async_nats::Client> {
		self.client
			.get_or_try_init(|| async {
				let connect = async_nats::ConnectOptions::new()
					.connection_timeout(NATS_TIMEOUT)
					.name("reloop-service")
					.event_callback(|event| async move {
						// Core NATS drops messages a subscriber can't keep up
						// with (its buffer is full). Dropped delivery or bounce
						// events mean statuses and reputation silently go stale,
						// so make that visible.
						match event {
							async_nats::Event::SlowConsumer(sid) => tracing::warn!(
								subscription = sid,
								"NATS subscriber is too slow; messages are being dropped"
							),
							async_nats::Event::Disconnected => tracing::warn!("NATS disconnected"),
							async_nats::Event::Connected => tracing::info!("NATS connected"),
							_ => {}
						}
					})
					.connect(self.url.as_ref());
				// connection_timeout covers one attempt; the outer limit also
				// bounds DNS and the handshake.
				tokio::time::timeout(NATS_TIMEOUT * 2, connect)
					.await
					.context("NATS connect timed out")?
					.context("NATS connect failed")
			})
			.await
			.cloned()
	}

	/// Connects (if needed) and flushes pending writes. A successful connect
	/// already includes the server handshake; async-nats' `flush` does not
	/// wait for a server reply.
	pub async fn ping(&self) -> anyhow::Result<()> {
		let client = self.client().await?;
		tokio::time::timeout(NATS_TIMEOUT, client.flush())
			.await
			.context("NATS flush timed out")?
			.context("NATS flush failed")
	}

	/// Publishes `payload` as JSON on `subject`. Callers treat this as
	/// best-effort, so it never waits longer than the NATS timeout.
	pub async fn publish<T: Serialize>(&self, subject: &str, payload: &T) -> anyhow::Result<()> {
		self.send(subject, payload, None).await
	}

	/// Like [`Bus::publish`], with `Nats-Msg-Id` set so JetStream consumers
	/// deduplicate retries.
	pub async fn publish_with_msg_id<T: Serialize>(
		&self,
		subject: &str,
		payload: &T,
		msg_id: &str,
	) -> anyhow::Result<()> {
		self.send(subject, payload, Some(msg_id)).await
	}

	async fn send<T: Serialize>(
		&self,
		subject: &str,
		payload: &T,
		msg_id: Option<&str>,
	) -> anyhow::Result<()> {
		let body = serde_json::to_vec(payload).context("NATS payload is not serializable")?;
		let publish = async {
			let client = self.client().await?;
			// An empty id is treated as absent, like the TS `if (options?.msgId)`.
			match msg_id.filter(|id| !id.is_empty()) {
				Some(id) => {
					let mut headers = async_nats::HeaderMap::new();
					headers.insert("Nats-Msg-Id", id);
					client
						.publish_with_headers(subject.to_string(), headers, body.into())
						.await?;
				}
				None => client.publish(subject.to_string(), body.into()).await?,
			}
			anyhow::Ok(())
		};
		// Publishing only queues the message, but the queue blocks when it is
		// full during an outage; connect gets its own (longer) limit above.
		tokio::time::timeout(NATS_TIMEOUT * 3, publish)
			.await
			.with_context(|| format!("NATS publish to {subject} timed out"))?
			.with_context(|| format!("NATS publish to {subject} failed"))
	}
}

/// The settings `MessageBus.ensureStream` creates a stream with: kept while
/// a consumer is interested, on disk, for at most a day, deduplicating
/// `Nats-Msg-Id`s over two minutes.
fn stream_config(name: &str, subjects: &[&str]) -> jetstream::stream::Config {
	jetstream::stream::Config {
		name: name.to_string(),
		subjects: subjects.iter().map(|subject| subject.to_string()).collect(),
		retention: jetstream::stream::RetentionPolicy::Interest,
		max_age: Duration::from_secs(24 * 60 * 60),
		storage: jetstream::stream::StorageType::File,
		num_replicas: 1,
		discard: jetstream::stream::DiscardPolicy::Old,
		duplicate_window: Duration::from_secs(2 * 60),
		..Default::default()
	}
}

impl Bus {
	/// `MessageBus.ensureStream`: creates the JetStream stream `name` over
	/// `subjects` when it does not exist. An existing stream is left exactly
	/// as it is, even if its settings differ. Returns whether it was created.
	pub async fn ensure_stream(&self, name: &str, subjects: &[&str]) -> anyhow::Result<bool> {
		let jetstream = jetstream::new(self.client().await?);
		let ensure = async {
			match jetstream.get_stream(name).await {
				Ok(_) => return anyhow::Ok(false),
				Err(error) if !is_stream_not_found(&error) => {
					return Err(anyhow::Error::new(error).context("JetStream stream lookup failed"));
				}
				Err(_) => {}
			}
			match jetstream.create_stream(stream_config(name, subjects)).await {
				Ok(_) => Ok(true),
				// Another replica created it in between.
				Err(error) if is_stream_name_taken(&error) => Ok(false),
				Err(error) => {
					Err(anyhow::Error::new(error).context("JetStream stream create failed"))
				}
			}
		};
		let created = tokio::time::timeout(NATS_TIMEOUT * 3, ensure)
			.await
			.with_context(|| format!("JetStream stream {name} timed out"))??;
		if created {
			tracing::info!(stream = name, ?subjects, "JetStream stream created");
		} else {
			tracing::info!(stream = name, "JetStream stream already exists");
		}
		Ok(created)
	}
}

fn is_stream_not_found(error: &jetstream::context::GetStreamError) -> bool {
	matches!(error.kind(), GetStreamErrorKind::JetStream(api) if api.error_code() == ErrorCode::STREAM_NOT_FOUND)
}

fn is_stream_name_taken(error: &jetstream::context::CreateStreamError) -> bool {
	matches!(error.kind(), CreateStreamErrorKind::JetStream(api) if api.error_code() == ErrorCode::STREAM_NAME_EXIST)
}

/// Handlers of one subscription that may run at once. Past this, the
/// subscription stops reading and messages wait in async-nats' buffer (and,
/// if that fills, the server's slow-consumer limit), which bounds the
/// database connections one hot subject can take.
const SUBSCRIPTION_CONCURRENCY: usize = 32;

/// Backoff between attempts to (re)subscribe while NATS is unreachable.
const RESUBSCRIBE_MIN: Duration = Duration::from_millis(500);
const RESUBSCRIBE_MAX: Duration = Duration::from_secs(30);

impl Bus {
	/// Spawns a task that handles every message on `subject` (in `queue`
	/// group if given) until shutdown. Wire-compatible with
	/// `MessageBus.subscribe`: core NATS, JSON body decoded into `T`.
	///
	/// - A body that does not decode, or a handler that returns `Err`, is
	///   logged with the subject and the subscription carries on, like the TS
	///   `console.error` inside its `for await`.
	/// - Unlike TS, which awaits each callback before reading the next
	///   message, every message runs in its own task (at most
	///   [`SUBSCRIPTION_CONCURRENCY`] at once), so one slow handler does not
	///   stall the subject. Handlers must therefore not rely on message order.
	/// - The service boots even when NATS is down: connecting and subscribing
	///   are retried in the background with backoff, and never panic. Once
	///   connected, async-nats reconnects and re-subscribes on its own.
	///
	/// The task lives as long as the Tokio runtime (it ends when `main`
	/// returns after `server::serve`); abort the handle to stop it earlier.
	pub fn subscribe<T, F, Fut>(
		&self,
		subject: &'static str,
		queue: Option<&'static str>,
		handler: F,
	) -> JoinHandle<()>
	where
		T: DeserializeOwned + Send + 'static,
		F: Fn(T) -> Fut + Send + Sync + 'static,
		Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
	{
		self.subscribe_inner(subject, queue, handler, None)
	}

	/// [`Bus::subscribe`], with `ready` fired once the SUB command is queued
	/// on the shared connection. NATS handles one connection's commands in
	/// order, so a publish on this `Bus` after that is delivered to it; tests
	/// rely on this because async-nats' `flush` does not wait for the server.
	fn subscribe_inner<T, F, Fut>(
		&self,
		subject: &'static str,
		queue: Option<&'static str>,
		handler: F,
		mut ready: Option<oneshot::Sender<()>>,
	) -> JoinHandle<()>
	where
		T: DeserializeOwned + Send + 'static,
		F: Fn(T) -> Fut + Send + Sync + 'static,
		Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
	{
		let bus = self.clone();
		let handler = Arc::new(handler);
		let permits = Arc::new(Semaphore::new(SUBSCRIPTION_CONCURRENCY));
		tokio::spawn(async move {
			let mut backoff = RESUBSCRIBE_MIN;
			loop {
				let mut subscription = match bus.open_subscription(subject, queue).await {
					Ok(subscription) => subscription,
					Err(error) => {
						tracing::warn!(
							subject,
							queue,
							error = format!("{error:#}"),
							retry_in_ms = backoff.as_millis() as u64,
							"NATS subscribe failed"
						);
						tokio::time::sleep(backoff).await;
						backoff = (backoff * 2).min(RESUBSCRIBE_MAX);
						continue;
					}
				};
				backoff = RESUBSCRIBE_MIN;
				tracing::info!(subject, queue, "NATS subscribed");
				if let Some(ready) = ready.take() {
					let _ = ready.send(());
				}
				while let Some(message) = subscription.next().await {
					// The semaphore is never closed, so this only waits.
					let Ok(permit) = permits.clone().acquire_owned().await else {
						return;
					};
					let handler = handler.clone();
					tokio::spawn(async move {
						let _permit = permit;
						handle_message(subject, &message.payload, handler.as_ref()).await;
					});
				}
				// The stream only ends when the client is closed or drained.
				tracing::warn!(subject, queue, "NATS subscription ended; resubscribing");
				tokio::time::sleep(backoff).await;
			}
		})
	}

	async fn open_subscription(
		&self,
		subject: &'static str,
		queue: Option<&'static str>,
	) -> anyhow::Result<async_nats::Subscriber> {
		let client = self.client().await?;
		let subscribe = async {
			match queue {
				Some(queue) => client.queue_subscribe(subject, queue.to_string()).await,
				None => client.subscribe(subject).await,
			}
		};
		tokio::time::timeout(NATS_TIMEOUT, subscribe)
			.await
			.context("NATS subscribe timed out")?
			.context("NATS subscribe failed")
	}
}

/// Decodes and handles one message; failures are logged, never propagated.
async fn handle_message<T, F, Fut>(subject: &str, payload: &[u8], handler: &F)
where
	T: DeserializeOwned,
	F: Fn(T) -> Fut,
	Fut: Future<Output = anyhow::Result<()>>,
{
	let event: T = match serde_json::from_slice(payload) {
		Ok(event) => event,
		Err(error) => {
			tracing::error!(subject, error = %error, "NATS message is not valid JSON for this event");
			return;
		}
	};
	if let Err(error) = handler(event).await {
		tracing::error!(
			subject,
			error = format!("{error:#}"),
			"NATS event handler failed"
		);
	}
}

#[cfg(test)]
mod tests {
	use std::sync::{
		Mutex,
		atomic::{AtomicUsize, Ordering},
	};

	use serde::Deserialize;

	use super::*;

	const LOCAL_NATS: &str = "nats://127.0.0.1:4222";

	async fn receive(subscription: &mut async_nats::Subscriber) -> async_nats::Message {
		tokio::time::timeout(Duration::from_secs(5), subscription.next())
			.await
			.expect("message not received")
			.expect("subscription closed")
	}

	#[tokio::test]
	async fn publishes_json_and_msg_id_like_the_ts_bus() {
		let bus = Bus::new(LOCAL_NATS);
		if bus.ping().await.is_err() {
			eprintln!("skipping: NATS not reachable at {LOCAL_NATS}");
			return;
		}
		let subscriber_client = async_nats::connect(LOCAL_NATS).await.unwrap();
		let subject = format!(
			"reloop-service.test.{}",
			hex::encode(rand::random::<[u8; 8]>())
		);
		let mut subscription = subscriber_client.subscribe(subject.clone()).await.unwrap();
		// async-nats' flush only drains the socket buffer; a message echoed on
		// the subscriber's own connection proves the server registered the
		// subscription before the bus publishes on another connection.
		subscriber_client
			.publish(subject.clone(), "probe".into())
			.await
			.unwrap();
		assert_eq!(receive(&mut subscription).await.payload.as_ref(), b"probe");

		let payload = serde_json::json!({ "apiKeyId": "key_1", "organizationId": "org_1" });
		bus.publish_with_msg_id(&subject, &payload, "msg-1")
			.await
			.unwrap();
		bus.publish(&subject, &payload).await.unwrap();

		let with_id = receive(&mut subscription).await;
		assert_eq!(
			with_id.payload.as_ref(),
			br#"{"apiKeyId":"key_1","organizationId":"org_1"}"#
		);
		let headers = with_id.headers.expect("headers missing");
		assert_eq!(
			headers.get("Nats-Msg-Id").map(|v| v.as_str()),
			Some("msg-1")
		);

		let plain = receive(&mut subscription).await;
		assert_eq!(plain.payload, with_id.payload);
		assert!(plain.headers.is_none());
	}

	#[tokio::test]
	async fn unreachable_server_fails_fast() {
		let bus = Bus::new("nats://127.0.0.1:1");
		let started = std::time::Instant::now();
		assert!(bus.publish(events::LOG_CREATED, &1).await.is_err());
		assert!(started.elapsed() < NATS_TIMEOUT * 3);
	}

	#[derive(Deserialize)]
	struct Event {
		n: u32,
	}

	fn unique_subject() -> &'static str {
		let subject = format!(
			"reloop-service.test.{}",
			hex::encode(rand::random::<[u8; 8]>())
		);
		Box::leak(subject.into_boxed_str())
	}

	async fn local_bus() -> Option<Bus> {
		let bus = Bus::new(LOCAL_NATS);
		if bus.ping().await.is_err() {
			eprintln!("skipping: NATS not reachable at {LOCAL_NATS}");
			return None;
		}
		Some(bus)
	}

	/// Subscribes and waits until the SUB is queued on `bus`'s connection, so
	/// later publishes on the same `bus` reach it.
	async fn subscribed<F, Fut>(
		bus: &Bus,
		subject: &'static str,
		queue: Option<&'static str>,
		handler: F,
	) -> JoinHandle<()>
	where
		F: Fn(Event) -> Fut + Send + Sync + 'static,
		Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
	{
		let (ready, is_ready) = oneshot::channel();
		let handle = bus.subscribe_inner(subject, queue, handler, Some(ready));
		tokio::time::timeout(Duration::from_secs(5), is_ready)
			.await
			.expect("subscription not ready")
			.expect("subscription task ended");
		handle
	}

	async fn wait_until(condition: impl Fn() -> bool) {
		tokio::time::timeout(Duration::from_secs(5), async {
			while !condition() {
				tokio::time::sleep(Duration::from_millis(10)).await;
			}
		})
		.await
		.expect("condition not met in time");
	}

	fn recorder(
		seen: &Arc<Mutex<Vec<u32>>>,
	) -> impl Fn(Event) -> std::future::Ready<anyhow::Result<()>> + use<> {
		let seen = seen.clone();
		move |event: Event| {
			seen.lock().unwrap().push(event.n);
			std::future::ready(Ok(()))
		}
	}

	#[tokio::test]
	async fn queue_group_shares_messages_and_plain_subscribers_get_all() {
		let Some(bus) = local_bus().await else { return };
		let subject = unique_subject();
		let queued = Arc::new(Mutex::new(Vec::new()));
		let fan_out = Arc::new(Mutex::new(Vec::new()));
		let handles = [
			subscribed(&bus, subject, Some("workers"), recorder(&queued)).await,
			subscribed(&bus, subject, Some("workers"), recorder(&queued)).await,
			subscribed(&bus, subject, None, recorder(&fan_out)).await,
		];

		for n in 0..20 {
			bus.publish(subject, &serde_json::json!({ "n": n }))
				.await
				.unwrap();
		}
		wait_until(|| queued.lock().unwrap().len() >= 20 && fan_out.lock().unwrap().len() >= 20)
			.await;
		// Give a duplicate delivery time to show up.
		tokio::time::sleep(Duration::from_millis(200)).await;
		for seen in [&queued, &fan_out] {
			let mut seen = seen.lock().unwrap().clone();
			seen.sort_unstable();
			assert_eq!(seen, (0..20).collect::<Vec<_>>());
		}
		handles.iter().for_each(JoinHandle::abort);
	}

	#[tokio::test]
	async fn bad_payloads_and_handler_errors_do_not_stop_the_subscription() {
		let Some(bus) = local_bus().await else { return };
		let subject = unique_subject();
		let calls = Arc::new(AtomicUsize::new(0));
		let handled = Arc::new(Mutex::new(Vec::new()));
		let handle = subscribed(&bus, subject, Some("workers"), {
			let (calls, handled) = (calls.clone(), handled.clone());
			move |event: Event| {
				calls.fetch_add(1, Ordering::SeqCst);
				let handled = handled.clone();
				async move {
					anyhow::ensure!(event.n != 1, "handler rejects event 1");
					handled.lock().unwrap().push(event.n);
					Ok(())
				}
			}
		})
		.await;

		let client = bus.client().await.unwrap();
		client.publish(subject, "not json".into()).await.unwrap();
		bus.publish(subject, &serde_json::json!({ "n": 1 }))
			.await
			.unwrap();
		bus.publish(subject, &serde_json::json!({ "other": true }))
			.await
			.unwrap();
		bus.publish(subject, &serde_json::json!({ "n": 2 }))
			.await
			.unwrap();

		wait_until(|| handled.lock().unwrap().contains(&2)).await;
		wait_until(|| calls.load(Ordering::SeqCst) == 2).await;
		assert_eq!(*handled.lock().unwrap(), vec![2]);
		assert!(!handle.is_finished());
		handle.abort();
	}

	/// A JetStream context on the local NATS, or `None` (and a note) when
	/// NATS is down or runs without JetStream (`-js`).
	async fn local_jetstream(bus: &Bus) -> Option<jetstream::Context> {
		let jetstream = jetstream::new(bus.client().await.ok()?);
		if let Err(error) = jetstream.query_account().await {
			eprintln!("skipping: JetStream not enabled on {LOCAL_NATS} ({error})");
			return None;
		}
		Some(jetstream)
	}

	#[tokio::test]
	async fn ensure_stream_creates_like_the_ts_bus_and_leaves_existing_streams_alone() {
		let Some(bus) = local_bus().await else { return };
		let Some(jetstream) = local_jetstream(&bus).await else {
			return;
		};
		let suffix = hex::encode(rand::random::<[u8; 8]>());
		let (created, existing) = (format!("rs-test-{suffix}"), format!("rs-test-old-{suffix}"));
		let subject = format!("reloop-service.test.{suffix}");
		let old_subject = format!("{subject}.old");

		let checks = {
			let (bus, jetstream) = (bus.clone(), jetstream.clone());
			let (created, existing) = (created.clone(), existing.clone());
			tokio::spawn(async move {
				assert!(bus.ensure_stream(&created, &[&subject]).await.unwrap());
				assert!(!bus.ensure_stream(&created, &[&subject]).await.unwrap());
				let config = jetstream
					.get_stream(&created)
					.await
					.unwrap()
					.info()
					.await
					.unwrap()
					.config
					.clone();
				assert_eq!(config.subjects, std::slice::from_ref(&subject));
				assert_eq!(
					config.retention,
					jetstream::stream::RetentionPolicy::Interest
				);
				assert_eq!(config.storage, jetstream::stream::StorageType::File);
				assert_eq!(config.discard, jetstream::stream::DiscardPolicy::Old);
				assert_eq!(config.max_age, Duration::from_secs(86_400));
				assert_eq!(config.duplicate_window, Duration::from_secs(120));
				assert_eq!(config.num_replicas, 1);

				// A stream made elsewhere with other settings is not touched.
				jetstream
					.create_stream(jetstream::stream::Config {
						name: existing.clone(),
						subjects: vec![old_subject.clone()],
						max_age: Duration::from_secs(3600),
						..Default::default()
					})
					.await
					.unwrap();
				assert!(!bus.ensure_stream(&existing, &[&subject]).await.unwrap());
				let config = jetstream
					.get_stream(&existing)
					.await
					.unwrap()
					.info()
					.await
					.unwrap()
					.config
					.clone();
				assert_eq!(config.subjects, [old_subject]);
				assert_eq!(config.max_age, Duration::from_secs(3600));
			})
		};
		let outcome = checks.await;
		for name in [&created, &existing] {
			let _ = jetstream.delete_stream(name).await;
		}
		if let Err(error) = outcome {
			std::panic::resume_unwind(error.into_panic());
		}
	}

	#[tokio::test]
	async fn subscribe_keeps_retrying_while_nats_is_down() {
		let bus = Bus::new("nats://127.0.0.1:1");
		let handle = bus.subscribe(events::LOG_CREATED, None, |_: Event| async { Ok(()) });
		tokio::time::sleep(Duration::from_millis(300)).await;
		assert!(!handle.is_finished());
		handle.abort();
	}
}
