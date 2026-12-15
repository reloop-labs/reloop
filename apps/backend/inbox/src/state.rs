//! What every handler, worker and subscriber gets. `FromRef` lets a handler
//! extract a single field (`State(db): State<PgPool>`) and lets the auth
//! extractors find the `Authenticator`.
//!
//! Groups do not add fields: their long-lived state lives in a struct in
//! their own folder, held by a field below (`mailstore`'s caches in
//! `mailstore::{message_index::IndexCache, content::ContentCache}`, the
//! socket limits in `routes::ws::WsState`).

use std::sync::Arc;

use axum::extract::FromRef;
use reloop_service::{auth::Authenticator, bus::Bus, cache::Redis};
use sqlx::PgPool;

use crate::{
	config::Config, health::HealthCache, mailstore::Mailstore, rooms::Rooms, routes::ws::WsState,
};

#[derive(Clone, FromRef)]
pub struct AppState {
	pub config: Arc<Config>,
	pub auth: Arc<Authenticator>,
	pub db: PgPool,
	/// One lazy, reconnecting Redis connection (health, idempotency, rate
	/// limits).
	pub redis: Redis,
	/// Lazy NATS client: `log.created`, `inbox.inbound_received`,
	/// `mailbox.created` / `mailbox.deleted`.
	pub bus: Bus,
	/// Outbound HTTP to sibling services (`reloop_service::http`: User-Agent,
	/// 10 s timeout). Calls that need longer (sends, AI streams) set
	/// `RequestBuilder::timeout`. Never point it at a user-supplied URL.
	pub http: reqwest::Client,
	/// Dovecot (doveadm + IMAP saves) and the mail caches.
	pub mailstore: Arc<Mailstore>,
	/// Live WebSocket rooms (`rooms/inbox.rooms.ts`).
	pub rooms: Arc<Rooms>,
	/// WebSocket limits and caps.
	pub ws: Arc<WsState>,
	/// `/health` answers from this short cache.
	pub health: Arc<HealthCache>,
}
