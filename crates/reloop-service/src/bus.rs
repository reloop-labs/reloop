//! NATS publisher wire-compatible with `@reloop/bus` (`MessageBus.publish`):
//! core NATS (not JetStream), subject = event name, body = the payload's JSON,
//! and a `Nats-Msg-Id` header when a message id is given. Bun subscribers
//! read Rust events unchanged.

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use serde::Serialize;
use tokio::sync::OnceCell;

/// Connecting, flushing and publishing are all bounded by this, so a NATS
/// outage costs a request at most a couple of seconds.
const NATS_TIMEOUT: Duration = Duration::from_secs(2);

/// Event names from `packages/bus/src/events.ts` (`BusEvent`).
pub mod events {
	pub const API_KEY_CREATED: &str = "api_key.created";
	pub const API_KEY_DELETED: &str = "api_key.deleted";
	pub const API_KEY_DISABLED: &str = "api_key.disabled";
	pub const API_KEY_ENABLED: &str = "api_key.enabled";
	pub const API_KEY_ROTATED: &str = "api_key.rotated";
	pub const API_KEY_UPDATED: &str = "api_key.updated";
	pub const LOG_CREATED: &str = "log.created";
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

#[cfg(test)]
mod tests {
	use futures_util::StreamExt;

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
}
