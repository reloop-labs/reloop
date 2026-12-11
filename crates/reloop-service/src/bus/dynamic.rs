//! Subscriptions to subjects only known at runtime, such as one per SSE
//! stream (`webhook.listen.<session>.event`) or a one-off reply subject.
//! The counterpart of `MessageBus.subscribeSubject` / `publishSubject`.
//!
//! Unlike [`Bus::subscribe`], these are owned by the caller: the
//! [`Subscription`] is the only handle, and dropping it unsubscribes. A
//! subscription is not re-created while NATS is unreachable; async-nats
//! re-subscribes it after a reconnect.

use std::time::Duration;

use anyhow::Context;
use futures_util::{Stream, StreamExt};
use serde::de::DeserializeOwned;

use super::{Bus, NATS_TIMEOUT};

/// Longest subject accepted. NATS has no hard limit, but subjects built
/// from user input should stay short.
const MAX_SUBJECT_LEN: usize = 512;

/// Whether `token` can be placed between two dots of a subject as a
/// literal: non-empty, printable ASCII, and none of `.`, `*`, `>`. Check
/// user-supplied ids with this before putting them in a subject, or a
/// caller could widen a subscription with a wildcard or reach another
/// session's subject.
pub fn is_valid_subject_token(token: &str) -> bool {
	!token.is_empty()
		&& token.len() <= 128
		&& token
			.bytes()
			.all(|b| b.is_ascii_graphic() && !matches!(b, b'.' | b'*' | b'>'))
}

/// A whole subject: dot-separated non-empty tokens of printable ASCII.
/// Wildcards are allowed (`*` and a final `>`), since subscriptions use them.
fn is_valid_subject(subject: &str) -> bool {
	subject.len() <= MAX_SUBJECT_LEN
		&& subject
			.split('.')
			.all(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_graphic()))
}

/// One runtime subscription; dropping it unsubscribes.
pub struct Subscription {
	subject: String,
	inner: async_nats::Subscriber,
}

impl Subscription {
	pub fn subject(&self) -> &str {
		&self.subject
	}

	/// The next raw message; `None` once the subscription is closed.
	pub async fn next_message(&mut self) -> Option<async_nats::Message> {
		self.inner.next().await
	}

	/// The next message decoded from JSON. Messages that do not decode are
	/// logged and skipped. `None` once the subscription is closed.
	pub async fn next_json<T: DeserializeOwned>(&mut self) -> Option<T> {
		loop {
			let message = self.inner.next().await?;
			if let Some(value) = decode(&self.subject, &message.payload) {
				return Some(value);
			}
		}
	}

	/// [`Subscription::next_json`], waiting at most `timeout`: `None` when
	/// nothing arrived in time or the subscription closed.
	pub async fn next_json_timeout<T: DeserializeOwned>(&mut self, timeout: Duration) -> Option<T> {
		tokio::time::timeout(timeout, self.next_json())
			.await
			.ok()
			.flatten()
	}

	/// Every decodable message, as a stream that unsubscribes when dropped
	/// (e.g. when an SSE client disconnects).
	pub fn into_json_stream<T: DeserializeOwned + Send + 'static>(
		self,
	) -> impl Stream<Item = T> + Send + 'static {
		let Self { subject, inner } = self;
		inner.filter_map(move |message| {
			let decoded = decode(&subject, &message.payload);
			std::future::ready(decoded)
		})
	}

	/// Unsubscribes now and waits for the command to be queued. Dropping
	/// does the same without waiting.
	pub async fn unsubscribe(mut self) {
		let _ = self.inner.unsubscribe().await;
	}
}

fn decode<T: DeserializeOwned>(subject: &str, payload: &[u8]) -> Option<T> {
	match serde_json::from_slice(payload) {
		Ok(value) => Some(value),
		Err(error) => {
			tracing::warn!(subject, error = %error, "NATS message is not valid JSON for this subject");
			None
		}
	}
}

impl Bus {
	/// `subscribeSubject`: subscribes to `subject` (wildcards allowed) for
	/// as long as the returned [`Subscription`] lives. Fails when NATS is
	/// unreachable or the subject is malformed.
	pub async fn subscribe_subject(
		&self,
		subject: impl Into<String>,
	) -> anyhow::Result<Subscription> {
		self.open_dynamic(subject.into(), None).await
	}

	/// [`Bus::subscribe_subject`] in a queue group: each message goes to one
	/// member of `queue`.
	pub async fn queue_subscribe_subject(
		&self,
		subject: impl Into<String>,
		queue: impl Into<String>,
	) -> anyhow::Result<Subscription> {
		self.open_dynamic(subject.into(), Some(queue.into())).await
	}

	async fn open_dynamic(
		&self,
		subject: String,
		queue: Option<String>,
	) -> anyhow::Result<Subscription> {
		anyhow::ensure!(is_valid_subject(&subject), "Invalid NATS subject");
		let client = self.client().await?;
		let subscribe = async {
			match queue {
				Some(queue) => client.queue_subscribe(subject.clone(), queue).await,
				None => client.subscribe(subject.clone()).await,
			}
		};
		let inner = tokio::time::timeout(NATS_TIMEOUT, subscribe)
			.await
			.context("NATS subscribe timed out")?
			.context("NATS subscribe failed")?;
		Ok(Subscription { subject, inner })
	}

	/// Request-style exchange: subscribes to `subject`, runs `trigger`
	/// (typically a publish asking someone to answer on `subject`), then
	/// waits up to `timeout` for the first JSON message. `Ok(None)` on
	/// timeout. The subscription is set up before `trigger` runs, and NATS
	/// handles one connection's commands in order, so a reply to a publish
	/// made on this `Bus` cannot be missed.
	pub async fn first_message<T, F, Fut>(
		&self,
		subject: impl Into<String>,
		timeout: Duration,
		trigger: F,
	) -> anyhow::Result<Option<T>>
	where
		T: DeserializeOwned,
		F: FnOnce() -> Fut,
		Fut: Future<Output = anyhow::Result<()>>,
	{
		let mut subscription = self.subscribe_subject(subject).await?;
		trigger().await?;
		Ok(subscription.next_json_timeout(timeout).await)
	}
}

#[cfg(test)]
mod tests {
	use serde::{Deserialize, Serialize};

	use super::*;

	const LOCAL_NATS: &str = "nats://127.0.0.1:4222";

	async fn local_bus() -> Option<Bus> {
		let bus = Bus::new(LOCAL_NATS);
		if bus.ping().await.is_err() {
			eprintln!("skipping: NATS not reachable at {LOCAL_NATS}");
			return None;
		}
		Some(bus)
	}

	fn unique(prefix: &str) -> String {
		format!("{prefix}.{}", hex::encode(rand::random::<[u8; 8]>()))
	}

	#[derive(Debug, PartialEq, Serialize, Deserialize)]
	struct Reply {
		ok: bool,
	}

	#[test]
	fn subject_tokens_reject_wildcards_and_separators() {
		assert!(is_valid_subject_token("wls_abc123"));
		assert!(is_valid_subject_token("whde_x-y"));
		for bad in ["", "a.b", "*", ">", "a b", "a\nb", "é", &"x".repeat(129)] {
			assert!(!is_valid_subject_token(bad), "{bad:?}");
		}
		assert!(is_valid_subject("webhook.listen.wls_1.result.*"));
		assert!(!is_valid_subject("webhook..x"));
		assert!(!is_valid_subject("a b"));
		assert!(!is_valid_subject(""));
	}

	#[tokio::test]
	async fn receives_runtime_subjects_and_skips_bad_payloads() {
		let Some(bus) = local_bus().await else { return };
		let subject = unique("reloop-service.test.dynamic");
		let mut subscription = bus.subscribe_subject(subject.clone()).await.unwrap();
		let client = bus.client().await.unwrap();
		client
			.publish(subject.clone(), "not json".into())
			.await
			.unwrap();
		bus.publish(&subject, &Reply { ok: true }).await.unwrap();
		let got: Option<Reply> = subscription.next_json_timeout(Duration::from_secs(5)).await;
		assert_eq!(got, Some(Reply { ok: true }));
		let none: Option<Reply> = subscription
			.next_json_timeout(Duration::from_millis(100))
			.await;
		assert_eq!(none, None);
	}

	#[tokio::test]
	async fn dropping_the_subscription_unsubscribes() {
		let Some(bus) = local_bus().await else { return };
		let subject = unique("reloop-service.test.dynamic");
		let stream = bus
			.subscribe_subject(subject.clone())
			.await
			.unwrap()
			.into_json_stream::<Reply>();
		drop(stream);
		// A request with no responders fails fast once the SUB is gone.
		let client = bus.client().await.unwrap();
		let outcome =
			tokio::time::timeout(Duration::from_secs(5), client.request(subject, "{}".into()))
				.await
				.expect("request hung: the subscription is still there");
		let error = outcome.expect_err("a subscriber answered");
		assert_eq!(error.kind(), async_nats::RequestErrorKind::NoResponders);
	}

	#[tokio::test]
	async fn first_message_returns_the_reply_or_none() {
		let Some(bus) = local_bus().await else { return };
		let subject = unique("reloop-service.test.reply");
		let reply: Option<Reply> = bus
			.first_message(subject.clone(), Duration::from_secs(5), || {
				let bus = bus.clone();
				let subject = subject.clone();
				async move { bus.publish(&subject, &Reply { ok: true }).await }
			})
			.await
			.unwrap();
		assert_eq!(reply, Some(Reply { ok: true }));

		let silent: Option<Reply> = bus
			.first_message(
				unique("reloop-service.test.reply"),
				Duration::from_millis(100),
				|| async { Ok(()) },
			)
			.await
			.unwrap();
		assert_eq!(silent, None);
	}

	#[tokio::test]
	async fn fails_fast_when_nats_is_down() {
		let bus = Bus::new("nats://127.0.0.1:1");
		assert!(bus.subscribe_subject("a.b").await.is_err());
		let bus = Bus::new(LOCAL_NATS);
		assert!(bus.subscribe_subject("a..b").await.is_err());
	}
}
