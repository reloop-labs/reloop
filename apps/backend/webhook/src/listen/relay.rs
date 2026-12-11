//! The SSE side of the relay: one stream per `listen` session.
//!
//! The session lives exactly as long as the stream. While it is open, test
//! events published on `webhook.listen.<session>.event` go down the stream
//! as `webhook` events, presence is refreshed with every heartbeat, and the
//! caller's credentials are checked again every minute. Dropping the stream
//! (client gone, shutdown, revoked credentials) unsubscribes from NATS and
//! removes presence.

use std::{future::Future, pin::Pin, sync::Arc};

use axum::response::sse::Event;
use futures_util::{Stream, StreamExt, stream};
use reloop_service::sse::json_event;
use serde_json::{Value, json};
use tokio::time::{Instant, Interval, MissedTickBehavior};

use super::{LISTEN_HEARTBEAT, ListenSession, store::ListenStore};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Credentials are re-checked every this many heartbeats (60 s).
pub const REAUTH_EVERY_TICKS: u64 = 4;
/// Consecutive failed re-checks before the stream is closed, so one blip in
/// the auth backend does not drop every listener.
pub const REAUTH_MAX_FAILURES: u8 = 2;

/// Where presence lives. [`ListenStore`] in production; tests swap it.
pub trait Presence: Send + Sync + 'static {
	fn save<'a>(&'a self, session: &'a ListenSession) -> BoxFuture<'a, anyhow::Result<()>>;
	fn remove<'a>(&'a self, session: &'a ListenSession) -> BoxFuture<'a, anyhow::Result<()>>;
}

impl Presence for ListenStore {
	fn save<'a>(&'a self, session: &'a ListenSession) -> BoxFuture<'a, anyhow::Result<()>> {
		Box::pin(ListenStore::save(self, session))
	}

	fn remove<'a>(&'a self, session: &'a ListenSession) -> BoxFuture<'a, anyhow::Result<()>> {
		Box::pin(ListenStore::remove(self, session))
	}
}

/// Whether the credentials that opened the stream still identify the same
/// caller. Returns `false` when they were revoked or now name someone else.
pub type Reauth = Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync>;

/// Removes presence when the stream goes away, however it ends.
struct SessionGuard {
	session: ListenSession,
	presence: Arc<dyn Presence>,
}

impl Drop for SessionGuard {
	fn drop(&mut self) {
		tracing::info!(
			session_id = %self.session.session_id,
			organization_id = %self.session.organization_id,
			"Webhook listener disconnected"
		);
		let session = self.session.clone();
		let presence = self.presence.clone();
		if let Ok(handle) = tokio::runtime::Handle::try_current() {
			handle.spawn(async move {
				if let Err(error) = presence.remove(&session).await {
					tracing::warn!(error = %format!("{error:#}"), "Could not remove listen presence");
				}
			});
		}
	}
}

/// Decoded messages from the session's subject.
pub type EventSource = Pin<Box<dyn Stream<Item = Value> + Send>>;

struct RelayState {
	source: EventSource,
	ticker: Interval,
	ticks: u64,
	failures: u8,
	reauth: Reauth,
	guard: SessionGuard,
}

/// The `ready` event, then every relayed test event. Presence must already
/// be saved and `source` subscribed (subscribe first, so a sender that sees
/// the session online cannot publish before anyone listens). In production
/// `source` is the NATS subscription's JSON stream; dropping it unsubscribes.
pub fn listen_events(
	session: ListenSession,
	source: EventSource,
	presence: Arc<dyn Presence>,
	reauth: Reauth,
) -> impl Stream<Item = Event> + Send + 'static {
	let ready = json_event(
		"ready",
		&json!({
			"sessionId": session.session_id,
			"heartbeatMs": LISTEN_HEARTBEAT.as_millis() as u64,
		}),
	);
	let mut ticker = tokio::time::interval_at(Instant::now() + LISTEN_HEARTBEAT, LISTEN_HEARTBEAT);
	ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
	let state = RelayState {
		source,
		ticker,
		ticks: 0,
		failures: 0,
		reauth,
		guard: SessionGuard { session, presence },
	};
	stream::once(async move { ready }).chain(stream::unfold(state, next_event))
}

async fn next_event(mut state: RelayState) -> Option<(Event, RelayState)> {
	loop {
		tokio::select! {
			message = state.source.next() => {
				// `None`: the subscription closed (NATS gone for good).
				let message = message?;
				return Some((json_event("webhook", &message), state));
			}
			_ = state.ticker.tick() => {
				state.ticks += 1;
				let guard = &state.guard;
				if let Err(error) = guard.presence.save(&guard.session).await {
					tracing::warn!(error = %format!("{error:#}"), "Could not refresh listen presence");
				}
				if state.ticks.is_multiple_of(REAUTH_EVERY_TICKS) {
					if (state.reauth)().await {
						state.failures = 0;
					} else {
						state.failures += 1;
						if state.failures >= REAUTH_MAX_FAILURES {
							tracing::info!(
								session_id = %guard.session.session_id,
								"Closing webhook listener: its credentials are no longer valid"
							);
							return None;
						}
					}
				}
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use std::{
		sync::{
			Mutex,
			atomic::{AtomicBool, AtomicUsize, Ordering},
		},
		time::Duration,
	};

	use reloop_service::sse::{SseLimits, SseStreams, response};
	use tokio::sync::mpsc;

	use super::*;
	use crate::listen::{new_session_id, now_iso};

	#[derive(Default)]
	struct FakePresence {
		saves: AtomicUsize,
		removed: Mutex<Vec<String>>,
	}

	impl Presence for FakePresence {
		fn save<'a>(&'a self, _: &'a ListenSession) -> BoxFuture<'a, anyhow::Result<()>> {
			self.saves.fetch_add(1, Ordering::SeqCst);
			Box::pin(async { Ok(()) })
		}

		fn remove<'a>(&'a self, session: &'a ListenSession) -> BoxFuture<'a, anyhow::Result<()>> {
			self.removed
				.lock()
				.unwrap()
				.push(session.session_id.clone());
			Box::pin(async { Ok(()) })
		}
	}

	fn session() -> ListenSession {
		ListenSession {
			session_id: new_session_id(),
			organization_id: "org_1".into(),
			user_id: "user_1".into(),
			forward_to: None,
			client: None,
			connected_at: now_iso(),
			api_key_id: Some(None),
		}
	}

	fn channel() -> (mpsc::UnboundedSender<Value>, EventSource) {
		let (tx, rx) = mpsc::unbounded_channel();
		let source = stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) });
		(tx, Box::pin(source))
	}

	fn valid_while(flag: Arc<AtomicBool>) -> Reauth {
		Arc::new(move || {
			let flag = flag.clone();
			Box::pin(async move { flag.load(Ordering::SeqCst) })
		})
	}

	async fn wait_removed(presence: &FakePresence) -> Vec<String> {
		for _ in 0..200 {
			let removed = presence.removed.lock().unwrap().clone();
			if !removed.is_empty() {
				return removed;
			}
			tokio::task::yield_now().await;
			tokio::time::sleep(Duration::from_millis(5)).await;
		}
		Vec::new()
	}

	async fn frame(body: &mut axum::body::BodyDataStream) -> Option<String> {
		let bytes = tokio::time::timeout(Duration::from_secs(5), body.next())
			.await
			.expect("no frame")?
			.unwrap();
		Some(String::from_utf8(bytes.to_vec()).unwrap())
	}

	#[tokio::test]
	async fn sends_ready_then_relays_events_in_the_ts_wire_format() {
		let session = session();
		let id = session.session_id.clone();
		let (tx, source) = channel();
		let presence = Arc::new(FakePresence::default());
		let streams = SseStreams::new(SseLimits {
			per_organization: 1,
			per_user: 1,
		});
		let slot = streams.acquire("org_1", "user_1").unwrap();
		let events = listen_events(
			session,
			source,
			presence.clone(),
			valid_while(Arc::new(AtomicBool::new(true))),
		);
		let mut body = response(slot, events).into_body().into_data_stream();
		assert_eq!(
			frame(&mut body).await.unwrap(),
			format!("event: ready\ndata: {{\"sessionId\":\"{id}\",\"heartbeatMs\":15000}}\n\n")
		);
		tx.send(json!({"deliveryId": "wltd_1", "eventId": "whev_test_1", "eventType": "email.sent", "headers": {"Reloop-Test": "true"}, "rawBody": "{}"}))
			.unwrap();
		assert_eq!(
			frame(&mut body).await.unwrap(),
			"event: webhook\ndata: {\"deliveryId\":\"wltd_1\",\"eventId\":\"whev_test_1\",\"eventType\":\"email.sent\",\"headers\":{\"Reloop-Test\":\"true\"},\"rawBody\":\"{}\"}\n\n"
		);
		assert!(presence.removed.lock().unwrap().is_empty());

		// Client disconnects: the slot and presence go.
		drop(body);
		assert_eq!(wait_removed(&presence).await, vec![id]);
		assert_eq!(streams.open_for_organization("org_1"), 0);
	}

	#[tokio::test]
	async fn ends_when_the_subscription_closes() {
		let (tx, source) = channel();
		let presence = Arc::new(FakePresence::default());
		let mut events = Box::pin(listen_events(
			session(),
			source,
			presence.clone(),
			valid_while(Arc::new(AtomicBool::new(true))),
		));
		let _ready = events.next().await.unwrap();
		drop(tx);
		assert!(events.next().await.is_none());
		assert_eq!(wait_removed(&presence).await.len(), 1);
	}

	#[tokio::test(start_paused = true)]
	async fn refreshes_presence_each_heartbeat_and_closes_once_credentials_fail_twice() {
		let (_tx, source) = channel();
		let presence = Arc::new(FakePresence::default());
		let valid = Arc::new(AtomicBool::new(true));
		let mut events = Box::pin(listen_events(
			session(),
			source,
			presence.clone(),
			valid_while(valid.clone()),
		));
		let _ready = events.next().await.unwrap(); // ready

		// Valid credentials: the stream stays open past several re-checks.
		let open = tokio::time::timeout(LISTEN_HEARTBEAT * 9, events.next()).await;
		assert!(open.is_err(), "stream ended while credentials were valid");
		assert!(presence.saves.load(Ordering::SeqCst) >= 8);

		valid.store(false, Ordering::SeqCst);
		let ended = tokio::time::timeout(LISTEN_HEARTBEAT * 9, events.next()).await;
		assert!(
			matches!(ended, Ok(None)),
			"stream must end once credentials fail"
		);
		assert_eq!(wait_removed(&presence).await.len(), 1);
	}
}
