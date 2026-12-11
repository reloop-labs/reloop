//! Real-time collaborative editing: the y-websocket server behind the
//! dashboard's template editor (`useCollaboration`, a `y-websocket`
//! `WebsocketProvider` at `/api/template/collab/<templateId>`), a port of
//! the TS `collaboration.route.ts`, `plugins/room.ts` and
//! `utils/persistence.ts` on `yrs`.
//!
//! - [`socket`]: the upgrade (auth, origin, access, caps) and the per-socket
//!   loop (rate and size limits, ping, idle timeout, re-auth every minute).
//! - [`room`]: rooms, their lifecycle and persister, the [`Hub`].
//! - [`protocol`] / [`codec`]: y-websocket frames, parsed without trusting
//!   any length in them.
//! - [`presence`]: awareness with per-socket ownership of client ids.
//! - [`persistence`]: the Redis format shared with the TS service.
//!
//! The TS service's hidden `/rooms` and `/docs` admin routes live in
//! `routes/ai/rooms.rs`; [`store`] implements the `RoomStore` they use.
//!
//! Wiring (in `main.rs`):
//!
//! ```ignore
//! let state = AppState { collab: collab::Hub::from_config(&config.ws), .. };
//! let routes = routes.merge(collab::router());
//! let collab_task = collab::spawn(state.clone(), reloop_service::shutdown::wait());
//! reloop_service::server::serve(app, port).await?;
//! collab_task.await.ok(); // flushes every open document
//! ```

mod access;
mod codec;
mod persistence;
mod presence;
mod protocol;
mod room;
mod socket;
mod store;

use std::{sync::Arc, time::Duration};

use axum::{Router, routing::get};
use reloop_service::{config::env_parse, ws::WsConfig};
use tokio::task::JoinHandle;

pub use room::Hub;

use crate::state::AppState;

/// How often empty rooms are looked for.
const SWEEP_INTERVAL: Duration = Duration::from_secs(5);
/// How long shutdown waits for rooms to flush.
const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

impl Hub {
	/// The hub for this service: `config`'s origins and timers, with the
	/// sizes and caps collaboration needs. A Yjs sync of a large template is
	/// far above the generic 64 KiB message cap, so the default here is
	/// Bun's own 16 MiB, which bounded the TS server.
	///
	/// - `COLLAB_MAX_MESSAGE_BYTES` (16 MiB): largest frame or message.
	/// - `COLLAB_MAX_SOCKETS_PER_ORG` (200), `COLLAB_MAX_SOCKETS_PER_CLIENT`
	///   (20, per user or API key), `COLLAB_MAX_SOCKETS_PER_ROOM` (50).
	/// - `COLLAB_MAX_DOC_BYTES` (64 MiB): updates refused past this.
	/// - `COLLAB_ROOM_IDLE_SECONDS` (30, as TS): how long an empty room
	///   stays in memory before it is flushed and dropped.
	pub fn from_config(config: &WsConfig) -> Arc<Self> {
		let mut ws = config.clone();
		ws.max_message_bytes = env_parse("COLLAB_MAX_MESSAGE_BYTES", 16 * 1024 * 1024);
		ws.max_per_organization = env_parse("COLLAB_MAX_SOCKETS_PER_ORG", 200);
		ws.max_per_client = env_parse("COLLAB_MAX_SOCKETS_PER_CLIENT", 20);
		let defaults = room::Limits::default();
		let limits = room::Limits {
			per_room: env_parse("COLLAB_MAX_SOCKETS_PER_ROOM", defaults.per_room),
			max_doc_bytes: env_parse("COLLAB_MAX_DOC_BYTES", defaults.max_doc_bytes),
			idle_room: Duration::from_secs(env_parse(
				"COLLAB_ROOM_IDLE_SECONDS",
				defaults.idle_room.as_secs(),
			)),
			..defaults
		};
		Self::new(ws, limits)
	}
}

/// `GET /collab/{templateId}`, to be nested under `/api/template`.
pub fn router() -> Router<AppState> {
	Router::new().route("/collab/{templateId}", get(socket::collab))
}

/// Evicts idle rooms until `shutdown` resolves, then closes every socket
/// and flushes every room. Await the handle after the server stops: axum's
/// graceful shutdown does not wait for upgraded sockets.
pub fn spawn(
	state: AppState,
	shutdown: impl Future<Output = ()> + Send + 'static,
) -> JoinHandle<()> {
	tokio::spawn(async move {
		let hub = state.collab.clone();
		let mut sweep = tokio::time::interval(SWEEP_INTERVAL);
		sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
		tokio::pin!(shutdown);
		loop {
			tokio::select! {
				() = &mut shutdown => break,
				// The sweep runs to completion; shutdown waits for it.
				_ = sweep.tick() => hub.sweep().await,
			}
		}
		tracing::info!("[collab] shutting down; flushing open documents");
		hub.shutdown(SHUTDOWN_FLUSH_TIMEOUT).await;
	})
}
