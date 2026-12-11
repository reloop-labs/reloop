//! A room's awareness (who is here, their cursors), with the update rules of
//! `y-protocols/awareness` `applyAwarenessUpdate` plus the ownership the TS
//! server lacked: any client could overwrite or remove any other client's
//! presence (plan §5.5).
//!
//! - A Yjs client id belongs to the socket that first set a state for it.
//!   Updates to an id owned by another socket are dropped, unless that
//!   socket is the same user or API key (a reconnect that beats the old
//!   socket's close).
//! - When a socket leaves, its ids are cleared (state `null`, clock + 1) as
//!   the TS `removeAwarenessStates` on close did.
//! - A session socket's `user.name` / `user.email` / `user.avatar`, when the
//!   client sends them, are replaced with the verified profile, so a member
//!   cannot appear as someone else.
//! - States are bounded in size and count.

use std::{collections::HashMap, sync::Arc};

use bytes::Bytes;
use serde_json::Value;

use super::protocol::{self, AwarenessEntry};

/// Largest awareness state kept, in bytes of JSON. The dashboard sends a
/// few hundred (user, color, cursor anchors).
pub const MAX_STATE_BYTES: usize = 16 * 1024;
/// Yjs client ids one socket may hold (one `Y.Doc` per provider).
pub const MAX_IDS_PER_SOCKET: usize = 4;
/// Client ids remembered per room, cleared ones included.
pub const MAX_SLOTS: usize = 512;

pub type ConnId = u64;

/// The verified user behind a session socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
	pub name: String,
	pub email: String,
	pub image: Option<String>,
}

#[derive(Debug, Clone)]
struct Owner {
	conn: ConnId,
	identity: Arc<str>,
}

#[derive(Debug)]
struct Slot {
	clock: u64,
	/// JSON; `None` once the client left.
	state: Option<Arc<str>>,
	owner: Option<Owner>,
}

/// Who sent an awareness update.
pub struct Sender<'a> {
	pub conn: ConnId,
	/// `user:<id>` or `key:<id>` (`reloop_service::ws::client_identity`).
	pub identity: &'a Arc<str>,
	pub profile: Option<&'a Profile>,
}

#[derive(Debug, Default)]
pub struct Presence {
	slots: HashMap<u64, Slot>,
}

impl Presence {
	/// Applies what `sender` may change and returns the ids that changed
	/// (added, updated or removed, as `applyAwarenessUpdate` reports them).
	pub fn apply(&mut self, sender: &Sender<'_>, entries: &[AwarenessEntry<'_>]) -> Vec<u64> {
		let mut changed = Vec::new();
		for entry in entries {
			if entry.state.len() > MAX_STATE_BYTES {
				continue;
			}
			let state: Option<Arc<str>> = if entry.state == "null" {
				None
			} else {
				match normalize_state(entry.state, sender.profile) {
					Some(state) => Some(state.into()),
					None => continue,
				}
			};
			if !self.may_write(sender, entry.client, state.is_some()) {
				continue;
			}
			let slot = self.slots.get_mut(&entry.client);
			let current_clock = slot.as_ref().map_or(0, |slot| slot.clock);
			let has_state = slot.as_ref().is_some_and(|slot| slot.state.is_some());
			let newer = current_clock < entry.clock
				|| (current_clock == entry.clock && state.is_none() && has_state);
			if !newer {
				continue;
			}
			let owner = state.is_some().then(|| Owner {
				conn: sender.conn,
				identity: sender.identity.clone(),
			});
			match slot {
				Some(slot) => {
					slot.clock = entry.clock;
					slot.state = state;
					if owner.is_some() {
						slot.owner = owner;
					}
				}
				None => {
					if state.is_none() {
						// Nothing to remove; don't remember the id.
						continue;
					}
					self.slots.insert(
						entry.client,
						Slot {
							clock: entry.clock,
							state,
							owner,
						},
					);
				}
			}
			changed.push(entry.client);
		}
		changed
	}

	fn may_write(&mut self, sender: &Sender<'_>, client: u64, sets_state: bool) -> bool {
		match self.slots.get(&client).and_then(|slot| slot.owner.as_ref()) {
			Some(owner) if owner.conn == sender.conn => true,
			// The same user or key on a new socket takes the id over.
			Some(owner) => owner.identity == *sender.identity,
			None if !sets_state => self.slots.contains_key(&client),
			None => {
				let held = self
					.slots
					.values()
					.filter(|slot| slot.owner.as_ref().is_some_and(|o| o.conn == sender.conn))
					.count();
				if held >= MAX_IDS_PER_SOCKET {
					return false;
				}
				if !self.slots.contains_key(&client) && self.slots.len() >= MAX_SLOTS {
					// Forget cleared ids before refusing a new one.
					self.slots
						.retain(|_, slot| slot.state.is_some() || slot.owner.is_some());
					return self.slots.len() < MAX_SLOTS;
				}
				true
			}
		}
	}

	/// Clears every state `conn` owns, as the TS server's `close` handler,
	/// and returns those ids.
	pub fn leave(&mut self, conn: ConnId) -> Vec<u64> {
		let mut removed = Vec::new();
		for (client, slot) in &mut self.slots {
			if slot.owner.as_ref().is_some_and(|owner| owner.conn == conn) {
				slot.owner = None;
				if slot.state.take().is_some() {
					slot.clock += 1;
					removed.push(*client);
				}
			}
		}
		removed
	}

	/// An awareness frame for `clients` (`encodeAwarenessUpdate`): their
	/// current clock and state, `null` for those that left.
	pub fn encode(&self, clients: &[u64]) -> Option<Bytes> {
		let entries: Vec<(u64, u64, &str)> = clients
			.iter()
			.filter_map(|client| {
				let slot = self.slots.get(client)?;
				Some((*client, slot.clock, slot.state.as_deref().unwrap_or("null")))
			})
			.collect();
		(!entries.is_empty()).then(|| protocol::awareness(entries.into_iter()))
	}

	/// Every live state, sent to a joining client (TS `sendInitialSync`).
	pub fn encode_live(&self) -> Option<Bytes> {
		let live: Vec<u64> = self
			.slots
			.iter()
			.filter(|(_, slot)| slot.state.is_some())
			.map(|(client, _)| *client)
			.collect();
		self.encode(&live)
	}
}

/// Parses a state (dropping anything that is not JSON) and pins the
/// profile fields of a session socket.
fn normalize_state(state: &str, profile: Option<&Profile>) -> Option<String> {
	let Some(profile) = profile else {
		// Still has to be JSON: every client `JSON.parse`s it.
		serde_json::from_str::<serde::de::IgnoredAny>(state).ok()?;
		return Some(state.to_string());
	};
	let mut value: Value = serde_json::from_str(state).ok()?;
	if let Some(user) = value.get_mut("user").and_then(Value::as_object_mut) {
		if user.contains_key("name") {
			let name = if profile.name.trim().is_empty() {
				&profile.email
			} else {
				&profile.name
			};
			user.insert("name".into(), Value::String(name.clone()));
		}
		if user.contains_key("email") {
			user.insert("email".into(), Value::String(profile.email.clone()));
		}
		if user.contains_key("avatar") {
			match &profile.image {
				Some(image) => user.insert("avatar".into(), Value::String(image.clone())),
				None => user.remove("avatar"),
			};
		}
	}
	serde_json::to_string(&value).ok()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn entry(client: u64, clock: u64, state: &str) -> AwarenessEntry<'_> {
		AwarenessEntry {
			client,
			clock,
			state,
		}
	}

	fn sender<'a>(conn: ConnId, identity: &'a Arc<str>) -> Sender<'a> {
		Sender {
			conn,
			identity,
			profile: None,
		}
	}

	#[test]
	fn follows_y_protocols_clock_rules() {
		let alice: Arc<str> = "user:alice".into();
		let mut presence = Presence::default();
		let a = sender(1, &alice);
		assert_eq!(presence.apply(&a, &[entry(10, 1, r#"{"x":1}"#)]), [10]);
		// Same clock with a state: stale, ignored.
		assert!(presence.apply(&a, &[entry(10, 1, r#"{"x":2}"#)]).is_empty());
		assert_eq!(presence.apply(&a, &[entry(10, 2, r#"{"x":2}"#)]), [10]);
		// Same clock with null removes.
		assert_eq!(presence.apply(&a, &[entry(10, 2, "null")]), [10]);
		assert!(presence.encode_live().is_none());
		// Removing an unknown id does nothing.
		assert!(presence.apply(&a, &[entry(11, 5, "null")]).is_empty());
	}

	#[test]
	fn a_socket_cannot_touch_another_users_presence() {
		let alice: Arc<str> = "user:alice".into();
		let mallory: Arc<str> = "user:mallory".into();
		let mut presence = Presence::default();
		presence.apply(&sender(1, &alice), &[entry(10, 1, r#"{"x":1}"#)]);
		let m = sender(2, &mallory);
		assert!(
			presence
				.apply(&m, &[entry(10, 9, r#"{"spoof":1}"#)])
				.is_empty()
		);
		assert!(presence.apply(&m, &[entry(10, 9, "null")]).is_empty());
		// Alice reconnecting on a new socket takes her id over.
		assert_eq!(
			presence.apply(&sender(3, &alice), &[entry(10, 2, r#"{"x":2}"#)]),
			[10]
		);
		// The old socket closing no longer clears it.
		assert!(presence.leave(1).is_empty());
		assert_eq!(presence.leave(3), [10]);
	}

	#[test]
	fn leaving_clears_states_with_a_higher_clock() {
		let alice: Arc<str> = "user:alice".into();
		let mut presence = Presence::default();
		presence.apply(&sender(1, &alice), &[entry(10, 4, r#"{"x":1}"#)]);
		assert_eq!(presence.leave(1), [10]);
		let frame = presence.encode(&[10]).unwrap();
		let Ok(protocol::Incoming::Awareness(entries)) = protocol::decode(&frame) else {
			panic!();
		};
		assert_eq!(entries, [entry(10, 5, "null")]);
	}

	#[test]
	fn bounds_ids_sizes_and_garbage() {
		let alice: Arc<str> = "user:alice".into();
		let mut presence = Presence::default();
		let a = sender(1, &alice);
		let entries: Vec<_> = (0..10).map(|id| entry(id, 1, "{}")).collect();
		assert_eq!(presence.apply(&a, &entries).len(), MAX_IDS_PER_SOCKET);
		let big = format!(r#"{{"x":"{}"}}"#, "a".repeat(MAX_STATE_BYTES));
		let b = sender(2, &alice);
		assert!(presence.apply(&b, &[entry(100, 1, &big)]).is_empty());
		assert!(presence.apply(&b, &[entry(100, 1, "{not json")]).is_empty());
	}

	#[test]
	fn pins_the_verified_profile() {
		let alice: Arc<str> = "user:alice".into();
		let profile = Profile {
			name: "Alice".into(),
			email: "alice@example.com".into(),
			image: None,
		};
		let mut presence = Presence::default();
		let s = Sender {
			conn: 1,
			identity: &alice,
			profile: Some(&profile),
		};
		presence.apply(
			&s,
			&[entry(
				1,
				1,
				r##"{"user":{"name":"CEO","email":"ceo@example.com","avatar":"x","color":"#fff"},"cursor":null}"##,
			)],
		);
		let frame = presence.encode_live().unwrap();
		let Ok(protocol::Incoming::Awareness(entries)) = protocol::decode(&frame) else {
			panic!();
		};
		assert_eq!(
			entries[0].state,
			r##"{"user":{"name":"Alice","email":"alice@example.com","color":"#fff"},"cursor":null}"##
		);
	}
}
