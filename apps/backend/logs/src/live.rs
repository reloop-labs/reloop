//! Live email-log updates for the dashboard.
//!
//! Each WebSocket client joins its organization's room; an update for an
//! email is only ever sent to the room of the organization that owns it.
//! Rooms are in memory, per instance; every instance receives the bus events
//! (no queue group, see `ingest/email_live.rs`) and serves its own clients.
//!
//! Joining is capped per organization and per client (an API key, or a
//! user's sessions), checked and counted under one lock, so a burst of
//! upgrades cannot get past the caps.

use std::{
	collections::HashMap,
	sync::{
		Arc, Mutex, MutexGuard,
		atomic::{AtomicU64, AtomicUsize, Ordering},
	},
};

use axum::extract::ws::Utf8Bytes;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::mpsc;

use crate::{
	db,
	email_status::display_status,
	js::{iso, or_empty_array},
};

/// Messages queued per client before further updates to it are dropped, so
/// one stalled socket cannot grow memory without bound.
pub const CLIENT_QUEUE: usize = 256;

type Room = HashMap<u64, mpsc::Sender<Utf8Bytes>>;

#[derive(Default)]
struct Rooms {
	by_organization: HashMap<String, Room>,
	/// Open sockets per client identity, across organizations.
	by_client: HashMap<String, usize>,
}

/// Most sockets per organization and per client on this instance.
#[derive(Debug, Clone, Copy)]
pub struct SocketLimits {
	pub per_organization: usize,
	pub per_client: usize,
}

/// Why a client could not join.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
	Organization(usize),
	Client(usize),
}

/// Organization rooms of connected WebSocket clients. Cheap to clone.
#[derive(Clone, Default)]
pub struct LiveHub {
	rooms: Arc<Mutex<Rooms>>,
	next_id: Arc<AtomicU64>,
	/// Clients in all rooms, so an instance without any can skip the
	/// database lookup behind every update without taking the lock.
	clients: Arc<AtomicUsize>,
}

/// A client's place in its organization's room; leaving the room happens on
/// drop, so a closed socket can never stay registered or counted.
pub struct Membership {
	hub: LiveHub,
	organization_id: String,
	client: String,
	id: u64,
}

impl Drop for Membership {
	fn drop(&mut self) {
		let mut rooms = self.hub.rooms();
		let Some(room) = rooms.by_organization.get_mut(&self.organization_id) else {
			return;
		};
		if room.remove(&self.id).is_none() {
			return;
		}
		if room.is_empty() {
			rooms.by_organization.remove(&self.organization_id);
		}
		if let Some(count) = rooms.by_client.get_mut(&self.client) {
			*count -= 1;
			if *count == 0 {
				rooms.by_client.remove(&self.client);
			}
		}
		self.hub.clients.fetch_sub(1, Ordering::Relaxed);
	}
}

impl LiveHub {
	fn rooms(&self) -> MutexGuard<'_, Rooms> {
		// A panic while holding the lock leaves the maps consistent.
		self.rooms
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
	}

	/// Adds a client to `organization_id`'s room, unless the organization or
	/// `client` already has `limits` sockets open. Messages for it arrive on
	/// `sender`; it leaves the room when the returned membership is dropped.
	pub fn join(
		&self,
		organization_id: &str,
		client: &str,
		sender: mpsc::Sender<Utf8Bytes>,
		limits: SocketLimits,
	) -> Result<Membership, Full> {
		let mut rooms = self.rooms();
		let in_organization = rooms
			.by_organization
			.get(organization_id)
			.map_or(0, HashMap::len);
		if in_organization >= limits.per_organization {
			return Err(Full::Organization(limits.per_organization));
		}
		let of_client = rooms.by_client.get(client).copied().unwrap_or(0);
		if of_client >= limits.per_client {
			return Err(Full::Client(limits.per_client));
		}
		let id = self.next_id.fetch_add(1, Ordering::Relaxed);
		rooms
			.by_organization
			.entry(organization_id.to_string())
			.or_default()
			.insert(id, sender);
		*rooms.by_client.entry(client.to_string()).or_default() += 1;
		self.clients.fetch_add(1, Ordering::Relaxed);
		Ok(Membership {
			hub: self.clone(),
			organization_id: organization_id.to_string(),
			client: client.to_string(),
			id,
		})
	}

	/// Sends `payload` as JSON to every open client of the organization.
	/// Closed or stalled clients are skipped.
	pub fn broadcast_to_org(&self, organization_id: &str, payload: &Value) {
		// Serialized once, outside the lock; each client gets a cheap clone.
		let text = Utf8Bytes::from(payload.to_string());
		let rooms = self.rooms();
		let Some(room) = rooms.by_organization.get(organization_id) else {
			return;
		};
		for sender in room.values() {
			if let Err(mpsc::error::TrySendError::Full(_)) = sender.try_send(text.clone()) {
				tracing::warn!(
					organization_id,
					"Live update dropped for a slow WebSocket client"
				);
			}
		}
	}

	/// Clients in one organization's room, or in all rooms.
	pub fn connected_clients(&self, organization_id: Option<&str>) -> usize {
		match organization_id {
			Some(organization_id) => self
				.rooms()
				.by_organization
				.get(organization_id)
				.map_or(0, HashMap::len),
			None => self.clients.load(Ordering::Relaxed),
		}
	}
}

/// The `email_log_updated` event's `data`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailLogLivePayload {
	pub id: String,
	pub subject: String,
	pub from_email: String,
	pub to_emails: Value,
	pub status: String,
	pub created_at: String,
	pub has_attachments: bool,
	pub source: String,
}

pub fn email_log_live_event(data: &EmailLogLivePayload) -> Value {
	serde_json::json!({ "type": "email_log_updated", "data": data })
}

/// Loads the email log and its event types and sends the update to the
/// owning organization's clients. Best effort: failures are logged.
pub async fn broadcast_email_log_live(hub: &LiveHub, db: &PgPool, email_log_id: &str) {
	if hub.connected_clients(None) == 0 {
		return;
	}
	let row = match db::find_live_email_log(db, email_log_id).await {
		Ok(Some(row)) => row,
		Ok(None) => return,
		Err(error) => {
			tracing::warn!(email_log_id, error = %error, "Failed to broadcast email log live update");
			return;
		}
	};
	let payload = EmailLogLivePayload {
		status: display_status(&row.status, row.event_types.iter().map(String::as_str)),
		has_attachments: row.attachments.as_array().is_some_and(|a| !a.is_empty()),
		created_at: iso(row.created_at),
		id: row.id,
		subject: row.subject,
		from_email: row.from_email,
		to_emails: or_empty_array(row.to_emails),
		source: row.source,
	};
	hub.broadcast_to_org(&row.organization_id, &email_log_live_event(&payload));
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	const NO_LIMITS: SocketLimits = SocketLimits {
		per_organization: usize::MAX,
		per_client: usize::MAX,
	};

	fn client(hub: &LiveHub, org: &str) -> (Membership, mpsc::Receiver<Utf8Bytes>) {
		let (tx, rx) = mpsc::channel(CLIENT_QUEUE);
		let client = format!("user:{}", cuid2::create_id());
		(hub.join(org, &client, tx, NO_LIMITS).unwrap(), rx)
	}

	#[test]
	fn caps_sockets_per_organization_and_per_client() {
		use crate::config::{WS_MAX_PER_CLIENT, WS_MAX_PER_ORGANIZATION};
		let limits = SocketLimits {
			per_organization: WS_MAX_PER_ORGANIZATION,
			per_client: WS_MAX_PER_CLIENT,
		};
		let hub = LiveHub::default();
		let join = |org: &str, client: &str| {
			let (tx, _rx) = mpsc::channel(1);
			hub.join(org, client, tx, limits)
		};

		// One client: the tenth socket joins, the eleventh does not, in any
		// organization; another client still can.
		let mut mine: Vec<_> = (0..WS_MAX_PER_CLIENT)
			.map(|_| join("org_a", "key:1").unwrap())
			.collect();
		assert_eq!(join("org_a", "key:1").err(), Some(Full::Client(10)));
		assert_eq!(join("org_b", "key:1").err(), Some(Full::Client(10)));
		// A closed socket frees its slot.
		mine.pop();
		mine.push(join("org_a", "key:1").unwrap());

		// One organization: the hundredth socket joins, the next does not.
		let mut many = Vec::new();
		for n in 0..WS_MAX_PER_ORGANIZATION - WS_MAX_PER_CLIENT {
			many.push(join("org_a", &format!("user:{n}")).unwrap());
		}
		assert_eq!(
			hub.connected_clients(Some("org_a")),
			WS_MAX_PER_ORGANIZATION
		);
		assert_eq!(
			join("org_a", "user:new").err(),
			Some(Full::Organization(100))
		);
		assert!(join("org_b", "user:new").is_ok());
	}

	fn drain(rx: &mut mpsc::Receiver<Utf8Bytes>) -> Vec<Value> {
		let mut out = Vec::new();
		while let Ok(text) = rx.try_recv() {
			out.push(serde_json::from_str(text.as_str()).unwrap());
		}
		out
	}

	#[test]
	fn registers_clients_in_organization_rooms_and_broadcasts() {
		let hub = LiveHub::default();
		let (c1, mut m1) = client(&hub, "org_123");
		let (c2, mut m2) = client(&hub, "org_123");
		let (c3, mut other) = client(&hub, "org_other");

		assert_eq!(hub.connected_clients(Some("org_123")), 2);
		assert_eq!(hub.connected_clients(None), 3);

		let event =
			json!({"type": "email_log_updated", "data": {"id": "em_1", "status": "delivered"}});
		hub.broadcast_to_org("org_123", &event);

		assert_eq!(drain(&mut m1), std::slice::from_ref(&event));
		assert_eq!(drain(&mut m2), [event]);
		assert!(drain(&mut other).is_empty());

		drop(c1);
		drop(c2);
		drop(c3);
		assert_eq!(hub.connected_clients(Some("org_123")), 0);
		assert_eq!(hub.connected_clients(None), 0);
	}

	#[test]
	fn skips_clients_that_are_not_open() {
		let hub = LiveHub::default();
		let (membership, receiver) = client(&hub, "org_closed");
		drop(receiver);
		hub.broadcast_to_org("org_closed", &json!({"type": "email_log_updated"}));
		assert_eq!(hub.connected_clients(Some("org_closed")), 1);
		drop(membership);
		assert_eq!(hub.connected_clients(None), 0);
	}

	#[test]
	fn a_full_queue_drops_messages_instead_of_blocking() {
		let hub = LiveHub::default();
		let (tx, mut rx) = mpsc::channel(1);
		let _membership = hub.join("org", "user:1", tx, NO_LIMITS).unwrap();
		hub.broadcast_to_org("org", &json!(1));
		hub.broadcast_to_org("org", &json!(2));
		assert_eq!(drain(&mut rx), [json!(1)]);
	}

	#[test]
	fn live_event_shape() {
		let payload = EmailLogLivePayload {
			id: "eml_1".into(),
			subject: "Hi".into(),
			from_email: "a@b.c".into(),
			to_emails: json!(["x@y.z"]),
			status: "opened".into(),
			created_at: "2026-01-01T00:00:00.000Z".into(),
			has_attachments: false,
			source: "transactional".into(),
		};
		assert_eq!(
			email_log_live_event(&payload),
			json!({
				"type": "email_log_updated",
				"data": {
					"id": "eml_1",
					"subject": "Hi",
					"fromEmail": "a@b.c",
					"toEmails": ["x@y.z"],
					"status": "opened",
					"createdAt": "2026-01-01T00:00:00.000Z",
					"hasAttachments": false,
					"source": "transactional"
				}
			})
		);
	}
}
