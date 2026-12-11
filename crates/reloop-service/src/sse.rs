//! Server-sent event streams with the same wire format as the Bun services
//! (`event: <name>\ndata: <json>\n\n`, heartbeat `: ping\n\n` every 15 s)
//! and the limits a long-lived response needs:
//!
//! - **Caps.** [`SseStreams::acquire`] refuses (429) a stream past the
//!   per-organization or per-user limit. The returned [`SseSlot`] travels
//!   with the response and frees its place when the stream ends or the
//!   client disconnects. Limits are per process: with N replicas an
//!   organization can hold N times the cap.
//! - **No idle timeout.** The heartbeat keeps proxies from closing a quiet
//!   stream; the stream lasts until the client leaves or the source ends.
//! - **Shutdown.** Streams end on [`crate::shutdown`] (fired by
//!   `server::serve` on SIGTERM) or [`SseStreams::close_all`], so graceful
//!   shutdown does not wait on them forever.
//!
//! ```ignore
//! let slot = state.sse.acquire(&org_id, &ctx.user_id)?;
//! let events = subscription.into_json_stream::<Value>()
//!     .map(|message| sse::json_event("webhook", &message));
//! Ok(sse::response(slot, events))
//! ```

use std::{
	collections::HashMap,
	convert::Infallible,
	sync::{Arc, Mutex},
	time::Duration,
};

use axum::{
	http::{HeaderValue, header},
	response::{
		IntoResponse, Response,
		sse::{Event, KeepAlive, Sse},
	},
};
use futures_util::{Stream, StreamExt};
use serde::Serialize;
use tokio::sync::watch;

use crate::error::ApiError;

/// Interval of the `: ping` comment, as `LISTEN_HEARTBEAT_MS` in TS.
pub const HEARTBEAT: Duration = Duration::from_secs(15);

/// How many streams may be open at once.
#[derive(Debug, Clone, Copy)]
pub struct SseLimits {
	pub per_organization: usize,
	pub per_user: usize,
}

#[derive(Default)]
struct Counts {
	organizations: HashMap<Arc<str>, usize>,
	users: HashMap<Arc<str>, usize>,
}

/// The open streams of one kind (e.g. webhook listen sessions), shared in
/// the service state.
pub struct SseStreams {
	limits: SseLimits,
	counts: Mutex<Counts>,
	closed: watch::Sender<bool>,
}

impl SseStreams {
	pub fn new(limits: SseLimits) -> Arc<Self> {
		Arc::new(Self {
			limits,
			counts: Mutex::default(),
			closed: watch::Sender::new(false),
		})
	}

	/// Takes a place for a new stream, or 429 when the organization or the
	/// user already has as many open as allowed.
	pub fn acquire(
		self: &Arc<Self>,
		organization_id: &str,
		user_id: &str,
	) -> Result<SseSlot, ApiError> {
		let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
		let org_open = counts
			.organizations
			.get(organization_id)
			.copied()
			.unwrap_or(0);
		let user_open = counts.users.get(user_id).copied().unwrap_or(0);
		let over = if org_open >= self.limits.per_organization {
			Some(("This organization", self.limits.per_organization))
		} else if user_open >= self.limits.per_user {
			Some(("This user", self.limits.per_user))
		} else {
			None
		};
		if let Some((who, max)) = over {
			return Err(ApiError::new(429, "Too many open streams")
				.why(format!("{who} already has {max} open event streams."))
				.fix("Close an existing stream before opening another."));
		}
		let organization: Arc<str> = Arc::from(organization_id);
		let user: Arc<str> = Arc::from(user_id);
		*counts
			.organizations
			.entry(organization.clone())
			.or_default() += 1;
		*counts.users.entry(user.clone()).or_default() += 1;
		Ok(SseSlot {
			streams: self.clone(),
			organization,
			user,
		})
	}

	/// Open streams of an organization.
	pub fn open_for_organization(&self, organization_id: &str) -> usize {
		let counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
		counts
			.organizations
			.get(organization_id)
			.copied()
			.unwrap_or(0)
	}

	/// Ends every stream of this set.
	pub fn close_all(&self) {
		self.closed.send_replace(true);
	}

	fn release(&self, organization: &str, user: &str) {
		let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
		let Counts {
			organizations,
			users,
		} = &mut *counts;
		decrement(organizations, organization);
		decrement(users, user);
	}
}

/// One fewer under `key`, removing the entry at zero so the maps only hold
/// organizations and users with open streams.
fn decrement(map: &mut HashMap<Arc<str>, usize>, key: &str) {
	if let Some(n) = map.get_mut(key) {
		*n -= 1;
		if *n == 0 {
			map.remove(key);
		}
	}
}

/// A place taken by [`SseStreams::acquire`]; freed on drop.
pub struct SseSlot {
	streams: Arc<SseStreams>,
	organization: Arc<str>,
	user: Arc<str>,
}

impl Drop for SseSlot {
	fn drop(&mut self) {
		self.streams.release(&self.organization, &self.user);
	}
}

/// `event: <name>\ndata: <json>\n\n`, as the TS `sseEvent`.
pub fn json_event(name: &str, data: &impl Serialize) -> Event {
	let data = serde_json::to_string(data).unwrap_or_else(|_| "null".into());
	Event::default().event(name).data(data)
}

/// The SSE response for `events`: heartbeat every [`HEARTBEAT`], the TS
/// service's headers, and an end on shutdown or `close_all`. `slot` is held
/// until the stream is dropped.
pub fn response<S>(slot: SseSlot, events: S) -> Response
where
	S: Stream<Item = Event> + Send + 'static,
{
	let mut closed = slot.streams.closed.subscribe();
	let stop = async move {
		tokio::select! {
			_ = closed.wait_for(|closed| *closed) => {},
			() = crate::shutdown::wait() => {},
		}
	};
	let stream = events.take_until(Box::pin(stop)).map(move |event| {
		// Moved in, so the slot lives exactly as long as the stream.
		let _slot = &slot;
		Ok::<_, Infallible>(event)
	});
	let mut response = Sse::new(stream)
		.keep_alive(KeepAlive::new().interval(HEARTBEAT).text("ping"))
		.into_response();
	let headers = response.headers_mut();
	headers.insert(
		header::CONTENT_TYPE,
		HeaderValue::from_static("text/event-stream; charset=utf-8"),
	);
	headers.insert(
		header::CACHE_CONTROL,
		HeaderValue::from_static("no-cache, no-transform"),
	);
	// Tells nginx-style proxies not to buffer the stream.
	headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
	response
}

#[cfg(test)]
mod tests {
	use axum::body::BodyDataStream;
	use futures_util::stream;

	use super::*;

	fn limits() -> SseLimits {
		SseLimits {
			per_organization: 2,
			per_user: 1,
		}
	}

	#[test]
	fn caps_per_organization_and_user_and_frees_on_drop() {
		let streams = SseStreams::new(limits());
		let a = streams.acquire("org_1", "user_a").unwrap();
		let err = streams.acquire("org_1", "user_a").err().unwrap();
		assert_eq!(err.status, 429);
		assert_eq!(
			err.body.why.as_deref(),
			Some("This user already has 1 open event streams.")
		);
		let b = streams.acquire("org_1", "user_b").unwrap();
		let err = streams.acquire("org_1", "user_c").err().unwrap();
		assert_eq!(
			err.body.why.as_deref(),
			Some("This organization already has 2 open event streams.")
		);
		assert!(streams.acquire("org_2", "user_c").is_ok());
		assert_eq!(streams.open_for_organization("org_1"), 2);
		drop(a);
		assert_eq!(streams.open_for_organization("org_1"), 1);
		assert!(streams.acquire("org_1", "user_a").is_ok());
		drop(b);
		assert!(streams.counts.lock().unwrap().users.is_empty());
	}

	async fn next_frame(body: &mut BodyDataStream) -> Option<String> {
		let bytes = tokio::time::timeout(Duration::from_secs(30), body.next())
			.await
			.expect("no frame")?
			.unwrap();
		Some(String::from_utf8(bytes.to_vec()).unwrap())
	}

	#[tokio::test]
	async fn formats_events_like_the_ts_service_and_frees_the_slot_at_the_end() {
		let streams = SseStreams::new(limits());
		let slot = streams.acquire("org_1", "user_a").unwrap();
		let events = stream::iter([json_event(
			"ready",
			&serde_json::json!({"sessionId": "wls_1"}),
		)]);
		let response = response(slot, events);
		assert_eq!(
			response.headers()["content-type"],
			"text/event-stream; charset=utf-8"
		);
		assert_eq!(
			response.headers()["cache-control"],
			"no-cache, no-transform"
		);
		assert_eq!(response.headers()["x-accel-buffering"], "no");
		let mut body = response.into_body().into_data_stream();
		assert_eq!(
			next_frame(&mut body).await.unwrap(),
			"event: ready\ndata: {\"sessionId\":\"wls_1\"}\n\n"
		);
		assert_eq!(next_frame(&mut body).await, None);
		drop(body);
		assert_eq!(streams.open_for_organization("org_1"), 0);
	}

	#[tokio::test(start_paused = true)]
	async fn heartbeats_every_15_seconds_and_ends_on_close_all() {
		let streams = SseStreams::new(limits());
		let slot = streams.acquire("org_1", "user_a").unwrap();
		let mut body = response(slot, stream::pending())
			.into_body()
			.into_data_stream();
		assert_eq!(next_frame(&mut body).await.unwrap(), ": ping\n\n");
		streams.close_all();
		assert_eq!(next_frame(&mut body).await, None);
		drop(body);
		assert_eq!(streams.open_for_organization("org_1"), 0);
	}

	#[tokio::test]
	async fn a_disconnected_client_frees_its_slot() {
		let streams = SseStreams::new(limits());
		let slot = streams.acquire("org_1", "user_a").unwrap();
		let response = response(slot, stream::pending());
		assert_eq!(streams.open_for_organization("org_1"), 1);
		drop(response);
		assert_eq!(streams.open_for_organization("org_1"), 0);
	}
}
