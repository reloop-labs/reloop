//! `GET /api/template/collab/{templateId}`: the y-websocket endpoint the
//! dashboard's `WebsocketProvider` connects to.
//!
//! Before the upgrade, in this order: a WebSocket request (426), TS
//! `authCollab` (API key, then session, then OAuth; organization required;
//! 401), an allowed `Origin` for cookie sockets (403), the template in the
//! caller's organization (404; TS accepted and then closed with 1008),
//! membership of that organization (403), and the socket caps (429). After
//! it: the room join, then frames until the socket closes, with the
//! credentials checked again every minute.

use std::{sync::Arc, time::Duration};

use axum::{
	extract::{
		Path, State,
		ws::{Message, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection},
	},
	http::{HeaderMap, HeaderName, header},
	response::Response,
};
use bytes::Bytes;
use reloop_service::{
	ApiError, ApiResult,
	auth::AuthContext,
	ws::{self, Liveness, Tick, WsSlot},
};
use tokio::{
	sync::{mpsc, watch},
	time::Instant,
};

use super::{
	access,
	presence::{Profile, Sender},
	protocol::{self, Incoming},
	room::{Client, Close, JoinError, Limits, Room},
};
use crate::state::AppState;

/// The headers a credential can travel in; kept to re-check it later.
const CREDENTIAL_HEADERS: [HeaderName; 3] = [
	header::COOKIE,
	header::AUTHORIZATION,
	HeaderName::from_static("x-api-key"),
];

fn template_not_found(template_id: &str) -> ApiError {
	ApiError::new(404, format!("Template \"{template_id}\" not found"))
		.why("No template with this id exists in your active organization, or it was deleted.")
		.fix("Check the template id, or switch to the organization that owns it.")
}

fn not_a_member() -> ApiError {
	ApiError::new(403, "Not a member of this organization")
		.why("Your session's active organization is one you no longer belong to.")
		.fix("Switch to an organization you are a member of and reopen the template.")
}

fn shutting_down() -> ApiError {
	ApiError::new(503, "Service restarting")
		.why("The template service is shutting down.")
		.fix("Retry in a few seconds.")
}

fn room_full(max: usize) -> ApiError {
	ApiError::new(429, "Too many editors")
		.why(format!(
			"This template already has {max} open editing sessions."
		))
		.fix("Close the template in another tab or window and retry.")
}

/// Collaborate on a template
///
/// Real-time collaborative editing of a template over the y-websocket
/// protocol (Yjs sync and awareness). The room name is the template id.
#[utoipa::path(
	get,
	path = "/collab/{templateId}",
	tag = "Template",
	params(("templateId" = String, Path, description = "Template id; the room to join")),
	responses(
		(status = 101, description = "Switching to the y-websocket protocol"),
		(status = 401, description = "Not authenticated"),
		(status = 403, description = "Origin not allowed, or not a member"),
		(status = 404, description = "Template not found"),
		(status = 426, description = "Not a WebSocket request"),
		(status = 429, description = "Too many open connections"),
	),
	security(("apiKey" = []))
)]
pub async fn collab(
	State(state): State<AppState>,
	Path(template_id): Path<String>,
	headers: HeaderMap,
	upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> ApiResult<Response> {
	let upgrade = upgrade.map_err(|_| ws::upgrade_required())?;
	let Some(ctx) = state.auth.auth(&headers).await else {
		return Err(ApiError::unauthenticated());
	};
	let Some(organization_id) = ctx.organization_id.clone() else {
		return Err(ApiError::unauthenticated());
	};
	let hub = state.collab.clone();
	hub.ws.check_origin(&ctx, &headers)?;
	if !access::is_room_name(&template_id) {
		return Err(template_not_found(&template_id));
	}
	if !access::template_in_organization(&state.db, &template_id, &organization_id)
		.await
		.map_err(ApiError::internal)?
	{
		return Err(template_not_found(&template_id));
	}
	if !access::is_member(&state.db, &ctx, &organization_id)
		.await
		.map_err(ApiError::internal)?
	{
		return Err(not_a_member());
	}
	if hub.is_closing() {
		return Err(shutting_down());
	}
	let identity: Arc<str> = ws::client_identity(&ctx).into();
	let slot = hub.sockets.acquire(&organization_id, &identity)?;
	if hub.room_is_full(&template_id) {
		return Err(room_full(hub.limits.per_room));
	}
	let profile = access::profile(&state.db, &ctx)
		.await
		.map_err(ApiError::internal)?;

	let mut credentials = HeaderMap::new();
	for name in CREDENTIAL_HEADERS {
		if let Some(value) = headers.get(&name) {
			credentials.insert(name, value.clone());
		}
	}
	let session = Session {
		state,
		ctx,
		organization_id,
		template_id,
		identity,
		profile,
		credentials,
		_slot: slot,
	};
	Ok(hub
		.ws
		.limit(upgrade)
		.on_upgrade(move |socket| session.run(socket)))
}

struct Session {
	state: AppState,
	ctx: AuthContext,
	organization_id: String,
	template_id: String,
	identity: Arc<str>,
	profile: Option<Profile>,
	credentials: HeaderMap,
	/// Holds the socket's place under the per-organization and per-client
	/// caps until the socket ends.
	_slot: WsSlot,
}

/// Frames and bytes received in the current window.
struct Budget {
	started: Instant,
	frames: u32,
	bytes: usize,
	full_requests: u32,
}

impl Budget {
	fn new() -> Self {
		Self {
			started: Instant::now(),
			frames: 0,
			bytes: 0,
			full_requests: 0,
		}
	}

	fn spend(&mut self, bytes: usize, limits: &Limits) -> bool {
		if self.started.elapsed() >= limits.window {
			*self = Self::new();
		}
		self.frames += 1;
		self.bytes = self.bytes.saturating_add(bytes);
		self.frames <= limits.max_frames_per_window && self.bytes <= limits.max_bytes_per_window
	}

	/// Counts a request that costs a full encode (see
	/// [`Limits::max_full_requests_per_window`]).
	fn spend_full_request(&mut self, limits: &Limits) -> bool {
		self.full_requests += 1;
		self.full_requests <= limits.max_full_requests_per_window
	}
}

impl Session {
	async fn run(self, mut socket: WebSocket) {
		let hub = self.state.collab.clone();
		let send_timeout = hub.ws.send_timeout;
		let (tx, mut outbound) = mpsc::channel::<Bytes>(hub.limits.queue);
		let (kick_tx, mut kicked) = watch::channel::<Option<Close>>(None);
		let conn = hub.next_conn();
		let client = Client { tx, kick: kick_tx };
		let (room, initial) = match hub
			.join(
				&self.state.redis,
				&self.template_id,
				&self.organization_id,
				conn,
				client,
			)
			.await
		{
			Ok(joined) => joined,
			Err(error) => {
				let close = match error {
					JoinError::ShuttingDown => Close::RESTARTING,
					JoinError::Full => Close::ROOM_FULL,
					JoinError::WrongOrganization => Close::UNAUTHORIZED,
					JoinError::Unavailable(e) => {
						tracing::error!(room = %self.template_id, error = %e, "[collab] could not load the stored document");
						Close::UNAVAILABLE
					}
				};
				let _ = ws::send_within(
					&mut socket,
					ws::close_message(close.code, close.reason),
					send_timeout,
				)
				.await;
				return;
			}
		};
		tracing::info!(room = %self.template_id, clients = room.client_count(), "[collab] client joined");

		let close = self
			.serve(
				&mut socket,
				&room,
				conn,
				initial,
				&mut outbound,
				&mut kicked,
			)
			.await;
		let remaining = room.leave(conn);
		if let Some(close) = close {
			let _ = ws::send_within(
				&mut socket,
				ws::close_message(close.code, close.reason),
				send_timeout,
			)
			.await;
		}
		tracing::info!(room = %self.template_id, remaining, "[collab] client left");
	}

	/// The socket's loop. Returns the close frame to send, if any.
	async fn serve(
		&self,
		socket: &mut WebSocket,
		room: &Room,
		conn: u64,
		initial: Vec<Bytes>,
		outbound: &mut mpsc::Receiver<Bytes>,
		kicked: &mut watch::Receiver<Option<Close>>,
	) -> Option<Close> {
		let hub = &self.state.collab;
		let send_timeout = hub.ws.send_timeout;
		let user_info =
			access::user_info_json(&self.ctx, &self.organization_id, self.profile.as_ref());
		for frame in initial
			.into_iter()
			.chain(std::iter::once(protocol::user_info(&user_info)))
		{
			if !ws::send_within(socket, Message::Binary(frame), send_timeout).await {
				return None;
			}
		}
		let sender = Sender {
			conn,
			identity: &self.identity,
			profile: self.profile.as_ref(),
		};
		let mut live = Liveness::new(&hub.ws);
		let mut budget = Budget::new();
		loop {
			tokio::select! {
				incoming = socket.recv() => {
					live.touch();
					let data = match incoming {
						Some(Ok(Message::Binary(data))) => data,
						Some(Ok(Message::Close(_))) | None => return None,
						// tungstenite refuses a frame over the cap with a capacity
						// error; tell the client why instead of just dropping it.
						Some(Err(error)) => {
							let oversized = error.to_string().contains("too long");
							return oversized.then_some(Close::MESSAGE_TOO_BIG);
						}
						// Pings are answered by axum; text is not y-websocket.
						Some(Ok(_)) => continue,
					};
					if !budget.spend(data.len(), &hub.limits) {
						return Some(Close::RATE_LIMITED);
					}
					let message = match protocol::decode(&data) {
						Ok(message) => message,
						Err(error) => {
							tracing::warn!(room = %self.template_id, ?error, "[collab] malformed frame");
							return Some(Close::MALFORMED);
						}
					};
					if matches!(message, Incoming::SyncStep1(_) | Incoming::QueryAwareness)
						&& !budget.spend_full_request(&hub.limits)
					{
						return Some(Close::RATE_LIMITED);
					}
					match room.handle(&sender, message, &hub.limits) {
						Ok(replies) => {
							for reply in replies {
								if !ws::send_within(socket, Message::Binary(reply), send_timeout).await {
									return None;
								}
							}
						}
						Err(close) => return Some(close),
					}
				}
				Some(frame) = outbound.recv() => {
					if !ws::send_within(socket, Message::Binary(frame), send_timeout).await {
						return None;
					}
				}
				Ok(()) = kicked.changed() => {
					if let Some(close) = *kicked.borrow() {
						return Some(close);
					}
				}
				tick = live.tick() => match tick {
					Tick::Ping => {
						if !ws::send_within(socket, Message::Ping(Bytes::new()), send_timeout).await {
							return None;
						}
					}
					Tick::Reauth => {
						if !self.still_allowed().await {
							return Some(Close::UNAUTHORIZED);
						}
					}
					Tick::Idle => return None,
					Tick::Shutdown => return Some(Close::RESTARTING),
				},
			}
		}
	}

	/// The periodic re-check: the same credentials still authenticate the
	/// same user (or key), who is still a member of the room's organization,
	/// and the template still exists there. Switching the active
	/// organization in another tab does not close the editor; losing
	/// membership, a revoked key, a ban or a deleted template does.
	async fn still_allowed(&self) -> bool {
		let Some(now) = self.state.auth.auth(&self.credentials).await else {
			return false;
		};
		if now.user_id != self.ctx.user_id
			|| now.auth_type != self.ctx.auth_type
			|| now.api_key_id != self.ctx.api_key_id
		{
			return false;
		}
		let db = &self.state.db;
		let checks = async {
			let member = access::is_member(db, &now, &self.organization_id).await?;
			let exists =
				access::template_in_organization(db, &self.template_id, &self.organization_id)
					.await?;
			Ok::<_, sqlx::Error>(member && exists)
		};
		match tokio::time::timeout(Duration::from_secs(10), checks).await {
			Ok(Ok(allowed)) => allowed,
			// The credential itself was just re-verified; a database blip
			// should not drop every editor at once.
			Ok(Err(e)) => {
				tracing::warn!(room = %self.template_id, error = %e, "[collab] re-check query failed; keeping the socket");
				true
			}
			Err(_) => {
				tracing::warn!(room = %self.template_id, "[collab] re-check timed out; keeping the socket");
				true
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn budget_caps_frames_bytes_and_full_encodes() {
		let limits = Limits {
			max_frames_per_window: 3,
			max_bytes_per_window: 100,
			max_full_requests_per_window: 1,
			..Limits::default()
		};
		let mut budget = Budget::new();
		assert!(budget.spend(10, &limits));
		assert!(budget.spend(10, &limits));
		assert!(budget.spend(10, &limits));
		assert!(!budget.spend(10, &limits), "fourth frame");
		let mut budget = Budget::new();
		assert!(!budget.spend(101, &limits), "too many bytes");
		let mut budget = Budget::new();
		assert!(budget.spend_full_request(&limits));
		assert!(!budget.spend_full_request(&limits));
	}
}
