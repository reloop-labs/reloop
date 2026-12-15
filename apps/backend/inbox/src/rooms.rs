//! In-memory WebSocket rooms for live agent inbox notifications
//! (`rooms/inbox.rooms.ts`): connections grouped by organization, optionally
//! filtered by mailbox. One process, as in TS: more than one replica needs a
//! NATS fan-out first.
//!
//! The socket task (`routes/ws`) owns the receiving end of each client's
//! queue and writes frames to the socket; everything else pushes JSON text
//! through [`Rooms::broadcast_to_org`] / [`send_to_client`]. A full or closed
//! queue drops the frame, as `safeSend` ignored broken sockets.

use std::{
	collections::{HashMap, HashSet},
	sync::{Arc, Mutex},
};

use serde::Serialize;
use tokio::sync::mpsc;

/// Frames queued per socket before new ones are dropped.
pub const CLIENT_QUEUE: usize = 256;

/// `InboxWsClient`.
#[derive(Debug)]
pub struct InboxWsClient {
	pub id: String,
	pub user_id: Option<String>,
	organization_id: Mutex<Option<String>>,
	subscribed_mailboxes: Mutex<HashSet<String>>,
	/// Set for a socket opened with a restricted API key: the only mailboxes
	/// it may hear about. `None` means full access (sessions, unrestricted
	/// keys). Fixed at connect time, as in TS.
	pub allowed_mailboxes: Option<HashSet<String>>,
	sender: mpsc::Sender<String>,
}

impl InboxWsClient {
	/// A client and the queue its socket task drains.
	pub fn new(
		id: String,
		user_id: Option<String>,
		allowed_mailboxes: Option<HashSet<String>>,
	) -> (Arc<Self>, mpsc::Receiver<String>) {
		let (sender, receiver) = mpsc::channel(CLIENT_QUEUE);
		let client = Arc::new(Self {
			id,
			user_id,
			organization_id: Mutex::new(None),
			subscribed_mailboxes: Mutex::new(HashSet::new()),
			allowed_mailboxes,
			sender,
		});
		(client, receiver)
	}

	pub fn organization_id(&self) -> Option<String> {
		self.organization_id.lock().unwrap().clone()
	}

	#[cfg(test)]
	pub fn subscribed_mailboxes(&self) -> HashSet<String> {
		self.subscribed_mailboxes.lock().unwrap().clone()
	}

	/// `readyState === 1`: the socket task still drains the queue.
	pub fn is_open(&self) -> bool {
		!self.sender.is_closed()
	}
}

/// `safeSend` / `sendToClient`: queue `payload` as JSON text; dropped when
/// the socket is gone or too far behind.
pub fn send_to_client(client: &InboxWsClient, payload: &impl Serialize) {
	if !client.is_open() {
		return;
	}
	if let Ok(text) = serde_json::to_string(payload) {
		let _ = client.sender.try_send(text);
	}
}

/// `subscribeMailbox`. The WebSocket route never reaches it, as in TS (see
/// `routes/ws::handle`), so a socket's set stays empty and broadcasts are
/// not filtered by it; kept with the rest of the `inbox.rooms.ts` port.
#[cfg(test)]
pub fn subscribe_mailbox(client: &InboxWsClient, mailbox_id: &str) {
	client
		.subscribed_mailboxes
		.lock()
		.unwrap()
		.insert(mailbox_id.to_string());
}

/// `unsubscribeMailbox` (see [`subscribe_mailbox`]).
#[cfg(test)]
pub fn unsubscribe_mailbox(client: &InboxWsClient, mailbox_id: &str) {
	client
		.subscribed_mailboxes
		.lock()
		.unwrap()
		.remove(mailbox_id);
}

/// `clientMayReceive`: may this client receive an event for this mailbox?
pub fn client_may_receive(client: &InboxWsClient, mailbox_id: Option<&str>) -> bool {
	match &client.allowed_mailboxes {
		None => true,
		Some(allowed) => mailbox_id.is_some_and(|id| !id.is_empty() && allowed.contains(id)),
	}
}

/// The organization rooms (`orgRooms`).
#[derive(Debug, Default)]
pub struct Rooms {
	org_rooms: Mutex<HashMap<String, Vec<Arc<InboxWsClient>>>>,
}

impl Rooms {
	pub fn new() -> Arc<Self> {
		Arc::new(Self::default())
	}

	/// `joinOrgRoom`.
	pub fn join_org_room(&self, organization_id: &str, client: &Arc<InboxWsClient>) {
		let mut rooms = self.org_rooms.lock().unwrap();
		let room = rooms.entry(organization_id.to_string()).or_default();
		if !room.iter().any(|c| Arc::ptr_eq(c, client)) {
			room.push(client.clone());
		}
		*client.organization_id.lock().unwrap() = Some(organization_id.to_string());
	}

	/// `leaveOrgRoom`.
	pub fn leave_org_room(&self, organization_id: &str, client: &Arc<InboxWsClient>) {
		let mut rooms = self.org_rooms.lock().unwrap();
		if let Some(room) = rooms.get_mut(organization_id) {
			room.retain(|c| !Arc::ptr_eq(c, client));
			if room.is_empty() {
				rooms.remove(organization_id);
			}
		}
		let mut current = client.organization_id.lock().unwrap();
		if current.as_deref() == Some(organization_id) {
			*current = None;
		}
	}

	/// `removeClient`.
	pub fn remove_client(&self, client: &Arc<InboxWsClient>) {
		if let Some(organization_id) = client.organization_id() {
			self.leave_org_room(&organization_id, client);
		}
		client.subscribed_mailboxes.lock().unwrap().clear();
	}

	/// `broadcastToOrg`: every client of the organization, minus restricted
	/// keys' sockets that may not see the mailbox and, when `mailbox_id` is
	/// given, sockets subscribed to other mailboxes only.
	pub fn broadcast_to_org(
		&self,
		organization_id: &str,
		payload: &impl Serialize,
		mailbox_id: Option<&str>,
	) {
		let clients = match self.org_rooms.lock().unwrap().get(organization_id) {
			Some(room) => room.clone(),
			None => return,
		};
		let Ok(text) = serde_json::to_string(payload) else {
			return;
		};
		for client in clients {
			// Restricted API keys only hear about their own mailboxes.
			if !client_may_receive(&client, mailbox_id) {
				continue;
			}
			// A client subscribed to specific mailboxes only gets those.
			if let Some(mailbox_id) = mailbox_id.filter(|m| !m.is_empty()) {
				let subscribed = client.subscribed_mailboxes.lock().unwrap();
				if !subscribed.is_empty() && !subscribed.contains(mailbox_id) {
					continue;
				}
			}
			if client.is_open() {
				let _ = client.sender.try_send(text.clone());
			}
		}
	}

	/// `getConnectedClientCount`.
	pub fn connected_client_count(&self, organization_id: Option<&str>) -> usize {
		let rooms = self.org_rooms.lock().unwrap();
		match organization_id {
			Some(org) => rooms.get(org).map_or(0, Vec::len),
			None => rooms.values().map(Vec::len).sum(),
		}
	}
}

#[cfg(test)]
mod tests {
	//! `test/inbox-ws.test.ts` and the WebSocket half of
	//! `test/pending-send-and-ws-scope.test.ts`.
	use serde_json::{Value, json};

	use super::*;

	fn drain(receiver: &mut mpsc::Receiver<String>) -> Vec<Value> {
		let mut out = Vec::new();
		while let Ok(text) = receiver.try_recv() {
			out.push(serde_json::from_str(&text).unwrap());
		}
		out
	}

	fn types(messages: &[Value]) -> Vec<&str> {
		messages
			.iter()
			.map(|m| m["type"].as_str().unwrap())
			.collect()
	}

	#[test]
	fn registers_clients_in_organization_rooms_and_broadcasts() {
		let rooms = Rooms::default();
		let (client1, mut messages1) = InboxWsClient::new("c1".into(), None, None);
		let (client2, mut messages2) = InboxWsClient::new("c2".into(), None, None);

		rooms.join_org_room("org_123", &client1);
		rooms.join_org_room("org_123", &client2);
		assert_eq!(rooms.connected_client_count(Some("org_123")), 2);

		rooms.broadcast_to_org("org_123", &json!({"type": "test", "hello": "world"}), None);
		let first = drain(&mut messages1);
		assert_eq!(first, [json!({"type": "test", "hello": "world"})]);
		assert_eq!(drain(&mut messages2).len(), 1);

		// Mailbox specific filtering.
		subscribe_mailbox(&client1, "mb_1");
		subscribe_mailbox(&client2, "mb_2");
		rooms.broadcast_to_org("org_123", &json!({"type": "mb_1_event"}), Some("mb_1"));
		assert_eq!(drain(&mut messages1).len(), 1);
		assert_eq!(drain(&mut messages2).len(), 0);

		unsubscribe_mailbox(&client1, "mb_1");
		rooms.remove_client(&client1);
		rooms.remove_client(&client2);
		assert_eq!(rooms.connected_client_count(Some("org_123")), 0);
		assert_eq!(client1.organization_id(), None);
	}

	#[test]
	fn client_may_receive_cases() {
		let (open, _a) = InboxWsClient::new("open".into(), None, None);
		let (scoped, _b) = InboxWsClient::new(
			"scoped".into(),
			None,
			Some(HashSet::from(["mbx_agent".to_string()])),
		);
		assert!(client_may_receive(&open, Some("mbx_support")));
		assert!(client_may_receive(&open, None));
		assert!(client_may_receive(&scoped, Some("mbx_agent")));
		assert!(!client_may_receive(&scoped, Some("mbx_support")));
		assert!(!client_may_receive(&scoped, None));
	}

	#[test]
	fn restricted_sockets_only_hear_about_allowed_mailboxes() {
		let rooms = Rooms::default();
		let (open, mut open_messages) = InboxWsClient::new("open".into(), None, None);
		let (scoped, mut scoped_messages) = InboxWsClient::new(
			"scoped".into(),
			None,
			Some(HashSet::from(["mbx_agent".to_string()])),
		);
		rooms.join_org_room("org_scope", &open);
		rooms.join_org_room("org_scope", &scoped);

		rooms.broadcast_to_org("org_scope", &json!({"type": "agent"}), Some("mbx_agent"));
		rooms.broadcast_to_org(
			"org_scope",
			&json!({"type": "support"}),
			Some("mbx_support"),
		);
		rooms.broadcast_to_org("org_scope", &json!({"type": "no_mailbox"}), None);

		assert_eq!(
			types(&drain(&mut open_messages)),
			["agent", "support", "no_mailbox"]
		);
		assert_eq!(types(&drain(&mut scoped_messages)), ["agent"]);
		rooms.remove_client(&open);
		rooms.remove_client(&scoped);
	}

	#[test]
	fn closed_sockets_are_skipped() {
		let rooms = Rooms::default();
		let (client, receiver) = InboxWsClient::new("c".into(), None, None);
		rooms.join_org_room("org", &client);
		drop(receiver);
		assert!(!client.is_open());
		rooms.broadcast_to_org("org", &json!({"type": "x"}), None);
		send_to_client(&client, &json!({"type": "y"}));
	}
}
