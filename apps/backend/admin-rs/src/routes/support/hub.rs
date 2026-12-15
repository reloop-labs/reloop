//! Live support chat state, shared through `AppState::support`: the rooms
//! and lobby of `support.rooms.ts`, ported in full by the scaffold because
//! sending-ips (`notify-owner`) and the signup welcome broadcast through
//! them too. The socket registry (`support.ws-guard.ts`: per-user cap,
//! idle timeout, periodic re-auth) belongs here as well; the support group
//! adds it as a field of [`SupportHub`].
//!
//! A conversation room holds the customer and any admins viewing the
//! thread; the lobby holds admins watching every conversation. Each socket
//! task owns a [`SupportClient`] and drains its channel into the socket.
//!
//! [`SupportSockets`] and [`recheck`] are `support.ws-guard.ts`: the per-user
//! socket cap, the 30-minute idle timeout and the periodic session re-check
//! that closes a socket whose user signed out, was banned, or gained or lost
//! the platform-admin role. Each socket task runs its own re-check timer
//! (`ws.rs`) instead of one shared sweep.

use std::{
	collections::{HashMap, HashSet},
	future::Future,
	sync::{Arc, Mutex},
	time::Duration,
};

use serde::Serialize;
use serde_json::json;
use tokio::sync::mpsc;

use crate::models::{SupportConversation, SupportMessage};

/// Frames queued per socket before new ones are dropped (a client that
/// stopped reading). The socket task should close such a client.
pub const CLIENT_QUEUE: usize = 256;

/// One open support socket, as the rooms see it. `tx` carries serialized
/// JSON frames to the socket task.
#[derive(Debug)]
pub struct SupportClient {
	pub id: String,
	pub user_id: String,
	pub is_platform_admin: bool,
	tx: mpsc::Sender<Arc<str>>,
}

impl SupportClient {
	/// A client and the receiving end its socket task forwards from.
	pub fn new(user_id: &str, is_platform_admin: bool) -> (Arc<Self>, mpsc::Receiver<Arc<str>>) {
		let (tx, rx) = mpsc::channel(CLIENT_QUEUE);
		let client = Arc::new(Self {
			id: cuid2::create_id(),
			user_id: user_id.to_string(),
			is_platform_admin,
			tx,
		});
		(client, rx)
	}

	/// `safeSend`: queue a frame; a closed or full client is skipped.
	fn send_raw(&self, frame: Arc<str>) {
		if self.tx.try_send(frame).is_err() {
			tracing::debug!(client = %self.id, "Support socket queue full or closed; frame dropped");
		}
	}

	/// `sendToClient`.
	pub fn send(&self, payload: &impl Serialize) {
		if let Some(frame) = encode(payload) {
			self.send_raw(frame);
		}
	}
}

fn encode(payload: &impl Serialize) -> Option<Arc<str>> {
	match serde_json::to_string(payload) {
		Ok(frame) => Some(Arc::from(frame)),
		Err(error) => {
			tracing::error!(error = %error, "Could not serialize a support frame");
			None
		}
	}
}

#[derive(Default)]
struct Rooms {
	/// conversation id → client id → client
	conversations: HashMap<String, HashMap<String, Arc<SupportClient>>>,
	lobby: HashMap<String, Arc<SupportClient>>,
	/// client id → conversations it joined (`joinedConversations`)
	joined: HashMap<String, HashSet<String>>,
}

impl Rooms {
	fn leave(&mut self, conversation_id: &str, client_id: &str) {
		if let Some(room) = self.conversations.get_mut(conversation_id) {
			room.remove(client_id);
			if room.is_empty() {
				self.conversations.remove(conversation_id);
			}
		}
		if let Some(joined) = self.joined.get_mut(client_id) {
			joined.remove(conversation_id);
			if joined.is_empty() {
				self.joined.remove(client_id);
			}
		}
	}

	fn room(&self, conversation_id: &str) -> Vec<Arc<SupportClient>> {
		self.conversations
			.get(conversation_id)
			.map(|room| room.values().cloned().collect())
			.unwrap_or_default()
	}

	fn lobby(&self) -> Vec<Arc<SupportClient>> {
		self.lobby.values().cloned().collect()
	}
}

/// What one `broadcastConversationUpdate` sends.
pub struct ConversationUpdate<'a> {
	pub conversation_id: &'a str,
	/// The admin view (internal fields, admin-side unread count).
	pub conversation_for_admin: &'a SupportConversation,
	/// The customer view.
	pub conversation_for_user: &'a SupportConversation,
	/// The new message, when the update is one.
	pub message: Option<&'a SupportMessage>,
}

/// Rooms, lobby and open sockets. Per process, as in TS: run one replica,
/// or add a NATS fan-out before scaling out.
#[derive(Default)]
pub struct SupportHub {
	rooms: Mutex<Rooms>,
	/// Open support sockets per user (`SupportSocketRegistry`).
	pub sockets: Arc<SupportSockets>,
}

impl SupportHub {
	pub fn new() -> Arc<Self> {
		Arc::new(Self::default())
	}

	fn rooms(&self) -> std::sync::MutexGuard<'_, Rooms> {
		self.rooms.lock().unwrap_or_else(|e| e.into_inner())
	}

	/// `joinConversationRoom`. Check access first (`assertConversationAccess`).
	pub fn join_conversation(&self, conversation_id: &str, client: &Arc<SupportClient>) {
		let mut rooms = self.rooms();
		rooms
			.conversations
			.entry(conversation_id.to_string())
			.or_default()
			.insert(client.id.clone(), client.clone());
		rooms
			.joined
			.entry(client.id.clone())
			.or_default()
			.insert(conversation_id.to_string());
	}

	/// `leaveConversationRoom`.
	pub fn leave_conversation(&self, conversation_id: &str, client: &SupportClient) {
		self.rooms().leave(conversation_id, &client.id);
	}

	/// `joinLobby`. Platform admins only; the caller checks.
	pub fn join_lobby(&self, client: &Arc<SupportClient>) {
		self.rooms().lobby.insert(client.id.clone(), client.clone());
	}

	/// `leaveLobby`.
	pub fn leave_lobby(&self, client: &SupportClient) {
		self.rooms().lobby.remove(&client.id);
	}

	/// `removeClient`: on socket close.
	pub fn remove_client(&self, client: &SupportClient) {
		let mut rooms = self.rooms();
		let joined: Vec<String> = rooms
			.joined
			.get(&client.id)
			.map(|set| set.iter().cloned().collect())
			.unwrap_or_default();
		for conversation_id in joined {
			rooms.leave(&conversation_id, &client.id);
		}
		rooms.lobby.remove(&client.id);
	}

	/// Whether a platform admin has the conversation open on a socket.
	pub fn admin_in_conversation(&self, conversation_id: &str) -> bool {
		self.rooms()
			.conversations
			.get(conversation_id)
			.is_some_and(|room| room.values().any(|client| client.is_platform_admin))
	}

	/// `broadcastToConversation`.
	pub fn broadcast_to_conversation(&self, conversation_id: &str, payload: &impl Serialize) {
		let Some(frame) = encode(payload) else { return };
		for client in self.rooms().room(conversation_id) {
			client.send_raw(frame.clone());
		}
	}

	/// `broadcastToLobby`.
	pub fn broadcast_to_lobby(&self, payload: &impl Serialize) {
		let Some(frame) = encode(payload) else { return };
		for client in self.rooms().lobby() {
			client.send_raw(frame.clone());
		}
	}

	/// `broadcastConversationUpdate`: a new message (if any) to the room and
	/// the lobby, the admin view to the lobby, and to the room the user view
	/// (admins in the room also get the admin view as `conversationAdmin`).
	pub fn broadcast_conversation_update(&self, update: ConversationUpdate<'_>) {
		if let Some(message) = update.message {
			// Customers in the room get admin messages from the support
			// persona (`SupportMessage::for_viewer`); the lobby is admins only.
			let created = encode(&json!({ "type": "message_created", "message": message }));
			let for_customer = encode(&json!({
				"type": "message_created",
				"message": message.clone().for_viewer(false),
			}));
			for client in self.rooms().room(update.conversation_id) {
				let frame = if client.is_platform_admin {
					&created
				} else {
					&for_customer
				};
				if let Some(frame) = frame {
					client.send_raw(frame.clone());
				}
			}
			if let Some(created) = &created {
				for client in self.rooms().lobby() {
					client.send_raw(created.clone());
				}
			}
		}
		self.broadcast_to_lobby(&json!({
			"type": "conversation_updated",
			"conversation": update.conversation_for_admin,
		}));
		let room = self.rooms().room(update.conversation_id);
		if room.is_empty() {
			return;
		}
		let for_user = encode(&json!({
			"type": "conversation_updated",
			"conversation": update.conversation_for_user,
		}));
		let for_admin = encode(&json!({
			"type": "conversation_updated",
			"conversation": update.conversation_for_user,
			"conversationAdmin": update.conversation_for_admin,
		}));
		for client in room {
			let frame = if client.is_platform_admin {
				&for_admin
			} else {
				&for_user
			};
			if let Some(frame) = frame {
				client.send_raw(frame.clone());
			}
		}
	}
}

/// `SUPPORT_WS_MAX_PAYLOAD_BYTES`: largest frame and message accepted. A
/// body is capped at 4000 characters; 4000 three-byte characters plus the
/// JSON envelope fit.
pub const MAX_PAYLOAD_BYTES: usize = 24 * 1024;
/// `SUPPORT_WS_TRANSPORT_IDLE_SECONDS`: a peer that sends nothing, not even
/// a pong, for this long is dropped.
pub const TRANSPORT_IDLE: Duration = Duration::from_secs(120);
/// `SUPPORT_WS_MAX_SOCKETS_PER_USER`: tabs, console and dashboard.
pub const MAX_SOCKETS_PER_USER: usize = 8;
/// `SUPPORT_WS_IDLE_MS`: close a socket whose client sent no message for
/// this long (protocol pings do not count).
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// `SUPPORT_WS_REAUTH_INTERVAL_MS`.
pub const REAUTH_INTERVAL: Duration = Duration::from_secs(30);

/// Who a session resolves to now (`SupportSession`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportSession {
	pub user_id: String,
	pub is_platform_admin: bool,
}

/// The open-socket count per user (`SupportSocketRegistry.add/remove`).
pub struct SupportSockets {
	max_per_user: usize,
	counts: Mutex<HashMap<String, usize>>,
}

impl Default for SupportSockets {
	fn default() -> Self {
		Self::new(MAX_SOCKETS_PER_USER)
	}
}

impl SupportSockets {
	pub fn new(max_per_user: usize) -> Self {
		Self {
			max_per_user,
			counts: Mutex::default(),
		}
	}

	fn counts(&self) -> std::sync::MutexGuard<'_, HashMap<String, usize>> {
		self.counts.lock().unwrap_or_else(|e| e.into_inner())
	}

	/// Takes a place for a new socket of `user_id`; `None` when the user
	/// already holds the maximum. The place is freed when the slot drops.
	pub fn try_add(self: &Arc<Self>, user_id: &str) -> Option<SocketSlot> {
		let mut counts = self.counts();
		let count = counts.entry(user_id.to_string()).or_default();
		if *count >= self.max_per_user {
			if *count == 0 {
				counts.remove(user_id);
			}
			return None;
		}
		*count += 1;
		Some(SocketSlot {
			sockets: self.clone(),
			user_id: user_id.to_string(),
		})
	}

	/// `countFor`.
	pub fn count_for(&self, user_id: &str) -> usize {
		self.counts().get(user_id).copied().unwrap_or(0)
	}

	fn remove(&self, user_id: &str) {
		let mut counts = self.counts();
		if let Some(count) = counts.get_mut(user_id) {
			*count -= 1;
			if *count == 0 {
				counts.remove(user_id);
			}
		}
	}
}

/// A place taken by [`SupportSockets::try_add`]; freed on drop.
pub struct SocketSlot {
	sockets: Arc<SupportSockets>,
	user_id: String,
}

impl Drop for SocketSlot {
	fn drop(&mut self) {
		self.sockets.remove(&self.user_id);
	}
}

/// `sweep` for one socket opened as `socket`, whose client last sent a
/// message `idle_for` ago: the close reason, or `None` to keep it.
///
/// - Idle past `idle_timeout`: "Idle timeout", without a session lookup.
/// - The session is gone (signed out, expired, banned), now belongs to
///   someone else, or its platform-admin flag changed (a demoted admin must
///   leave the lobby at once; a promoted user reconnects for the admin
///   view): "Session no longer valid".
/// - The lookup failed (auth backend unreachable): keep; the next check
///   retries, so a Redis blip does not drop every chat.
pub async fn recheck<F, Fut, E>(
	socket: &SupportSession,
	idle_for: Duration,
	idle_timeout: Duration,
	check: F,
) -> Option<&'static str>
where
	F: FnOnce() -> Fut,
	Fut: Future<Output = Result<Option<SupportSession>, E>>,
{
	if idle_for > idle_timeout {
		return Some("Idle timeout");
	}
	match check().await {
		Err(_) => None,
		Ok(Some(session)) if session == *socket => None,
		Ok(_) => Some("Session no longer valid"),
	}
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDateTime;
	use serde_json::Value;

	use super::*;
	use crate::models::{ConversationStatus, SenderRole};

	fn conversation(unread: i64) -> SupportConversation {
		SupportConversation {
			id: "scv_1".into(),
			user_id: "u1".into(),
			organization_id: None,
			status: ConversationStatus::Open,
			last_message_at: NaiveDateTime::default(),
			last_message_preview: None,
			created_at: NaiveDateTime::default(),
			updated_at: NaiveDateTime::default(),
			user_name: None,
			user_email: None,
			user_image: None,
			user_last_read_at: None,
			admin_last_read_at: None,
			customer_last_active_at: None,
			unread_count: unread,
		}
	}

	fn message() -> SupportMessage {
		SupportMessage {
			id: "smsg_1".into(),
			conversation_id: "scv_1".into(),
			sender_user_id: "u1".into(),
			sender_role: SenderRole::User,
			body: "hi".into(),
			created_at: NaiveDateTime::default(),
			sender_name: None,
			sender_email: None,
			sender_image: None,
		}
	}

	fn drain(rx: &mut mpsc::Receiver<Arc<str>>) -> Vec<Value> {
		let mut frames = Vec::new();
		while let Ok(frame) = rx.try_recv() {
			frames.push(serde_json::from_str(&frame).unwrap());
		}
		frames
	}

	#[test]
	fn customers_never_get_the_admin_view() {
		let hub = SupportHub::new();
		let (customer, mut customer_rx) = SupportClient::new("u1", false);
		let (admin, mut admin_rx) = SupportClient::new("a1", true);
		let (lobby_admin, mut lobby_rx) = SupportClient::new("a2", true);
		hub.join_conversation("scv_1", &customer);
		hub.join_conversation("scv_1", &admin);
		hub.join_lobby(&lobby_admin);

		let (for_admin, for_user, message) = (conversation(7), conversation(0), message());
		hub.broadcast_conversation_update(ConversationUpdate {
			conversation_id: "scv_1",
			conversation_for_admin: &for_admin,
			conversation_for_user: &for_user,
			message: Some(&message),
		});

		let customer_frames = drain(&mut customer_rx);
		assert_eq!(customer_frames.len(), 2);
		assert_eq!(customer_frames[0]["type"], "message_created");
		assert_eq!(customer_frames[1]["conversation"]["unreadCount"], 0);
		assert!(customer_frames[1].get("conversationAdmin").is_none());

		let admin_frames = drain(&mut admin_rx);
		assert_eq!(admin_frames[1]["conversationAdmin"]["unreadCount"], 7);

		let lobby_frames = drain(&mut lobby_rx);
		assert_eq!(lobby_frames.len(), 2);
		assert_eq!(lobby_frames[1]["conversation"]["unreadCount"], 7);
	}

	#[test]
	fn customers_get_admin_messages_from_the_support_persona() {
		let hub = SupportHub::new();
		let (customer, mut customer_rx) = SupportClient::new("u1", false);
		let (admin, mut admin_rx) = SupportClient::new("a1", true);
		let (lobby_admin, mut lobby_rx) = SupportClient::new("a2", true);
		hub.join_conversation("scv_1", &customer);
		hub.join_conversation("scv_1", &admin);
		hub.join_lobby(&lobby_admin);

		let mut reply = message();
		reply.sender_user_id = "a1".into();
		reply.sender_role = SenderRole::Admin;
		reply.sender_name = Some("Ada Lovelace".into());
		reply.sender_email = Some("ada@reloop.sh".into());
		let (for_admin, for_user) = (conversation(0), conversation(0));
		hub.broadcast_conversation_update(ConversationUpdate {
			conversation_id: "scv_1",
			conversation_for_admin: &for_admin,
			conversation_for_user: &for_user,
			message: Some(&reply),
		});

		let seen = &drain(&mut customer_rx)[0]["message"];
		assert_eq!(seen["senderUserId"], "support");
		assert_eq!(seen["senderEmail"], Value::Null);
		assert_eq!(seen["senderName"], "Ada");
		for rx in [&mut admin_rx, &mut lobby_rx] {
			let full = &drain(rx)[0]["message"];
			assert_eq!(full["senderUserId"], "a1");
			assert_eq!(full["senderEmail"], "ada@reloop.sh");
		}
	}

	#[test]
	fn knows_when_an_admin_is_in_the_room() {
		let hub = SupportHub::new();
		let (customer, _customer_rx) = SupportClient::new("u1", false);
		let (admin, _admin_rx) = SupportClient::new("a1", true);
		hub.join_conversation("scv_1", &customer);
		assert!(!hub.admin_in_conversation("scv_1"));
		hub.join_conversation("scv_1", &admin);
		assert!(hub.admin_in_conversation("scv_1"));
		assert!(!hub.admin_in_conversation("scv_2"));
		hub.leave_conversation("scv_1", &admin);
		assert!(!hub.admin_in_conversation("scv_1"));
	}

	#[test]
	fn removed_clients_get_nothing() {
		let hub = SupportHub::new();
		let (client, mut rx) = SupportClient::new("a1", true);
		hub.join_conversation("scv_1", &client);
		hub.join_conversation("scv_2", &client);
		hub.join_lobby(&client);
		hub.remove_client(&client);
		hub.broadcast_to_conversation("scv_1", &json!({ "x": 1 }));
		hub.broadcast_to_lobby(&json!({ "x": 2 }));
		assert!(drain(&mut rx).is_empty());
		assert!(hub.rooms().conversations.is_empty());
		assert!(hub.rooms().joined.is_empty());
	}

	fn session(user_id: &str, is_platform_admin: bool) -> SupportSession {
		SupportSession {
			user_id: user_id.into(),
			is_platform_admin,
		}
	}

	#[test]
	fn caps_open_sockets_per_user() {
		let sockets = Arc::new(SupportSockets::new(2));
		let a = sockets.try_add("u1");
		let b = sockets.try_add("u1");
		assert!(a.is_some() && b.is_some());
		assert!(sockets.try_add("u1").is_none());
		let other = sockets.try_add("u2");
		assert!(other.is_some());
		assert_eq!(sockets.count_for("u1"), 2);
	}

	#[test]
	fn frees_a_slot_when_a_socket_is_removed() {
		let sockets = Arc::new(SupportSockets::new(1));
		let first = sockets.try_add("u1");
		assert!(first.is_some());
		drop(first);
		assert_eq!(sockets.count_for("u1"), 0);
		assert!(sockets.try_add("u1").is_some());
		// The dropped slot leaves no empty entry behind.
		assert!(sockets.counts().is_empty());
	}

	const IDLE: Duration = Duration::from_secs(60);

	async fn verdict(
		socket: SupportSession,
		now: Result<Option<SupportSession>, &'static str>,
	) -> Option<&'static str> {
		recheck(&socket, Duration::ZERO, IDLE, || async { now }).await
	}

	#[tokio::test]
	async fn closes_a_demoted_admins_socket() {
		assert_eq!(
			verdict(session("admin", true), Ok(Some(session("admin", false)))).await,
			Some("Session no longer valid")
		);
	}

	#[tokio::test]
	async fn closes_sockets_whose_session_is_gone_or_changed_hands() {
		assert!(verdict(session("u1", false), Ok(None)).await.is_some());
		assert!(
			verdict(session("u1", false), Ok(Some(session("u2", false))))
				.await
				.is_some()
		);
		// A promoted user reconnects to get the admin view.
		assert!(
			verdict(session("u1", false), Ok(Some(session("u1", true))))
				.await
				.is_some()
		);
	}

	#[tokio::test]
	async fn keeps_sockets_whose_session_still_matches() {
		assert_eq!(
			verdict(session("u1", true), Ok(Some(session("u1", true)))).await,
			None
		);
	}

	#[tokio::test]
	async fn keeps_sockets_when_the_auth_backend_errors() {
		assert_eq!(verdict(session("u1", false), Err("redis down")).await, None);
	}

	#[tokio::test]
	async fn closes_idle_sockets_without_a_session_lookup() {
		let mut lookups = 0;
		let reason = recheck(&session("u1", false), Duration::from_secs(90), IDLE, || {
			lookups += 1;
			async { Ok::<_, ()>(Some(session("u1", false))) }
		})
		.await;
		assert_eq!(reason, Some("Idle timeout"));
		assert_eq!(lookups, 0);
		// Activity within the timeout keeps it open.
		let reason = recheck(
			&session("u1", false),
			Duration::from_secs(40),
			IDLE,
			|| async { Ok::<_, ()>(Some(session("u1", false))) },
		)
		.await;
		assert_eq!(reason, None);
	}

	#[test]
	fn a_full_queue_drops_frames_instead_of_blocking() {
		let hub = SupportHub::new();
		let (client, mut rx) = SupportClient::new("u1", false);
		hub.join_conversation("scv_1", &client);
		for i in 0..CLIENT_QUEUE + 10 {
			hub.broadcast_to_conversation("scv_1", &json!({ "i": i }));
		}
		assert_eq!(drain(&mut rx).len(), CLIENT_QUEUE);
	}
}
