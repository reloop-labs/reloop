//! The y-websocket wire protocol the dashboard's `WebsocketProvider` speaks:
//! one message per binary frame, `[type: varUint, ...]`.
//!
//! - `0` sync (`y-protocols/sync`): `[0, step1, stateVector]`,
//!   `[0, step2, update]`, `[0, update, update]`.
//! - `1` awareness: `[1, varUint8Array(awarenessUpdate)]`.
//! - `2` user info, server → client only: `[2, varString(json)]` with the
//!   verified `{id, activeOrganizationId, email, name, image}` (TS
//!   `MESSAGE_USER_INFO`; the client reads it in `useCollaboration`).
//! - `3` query awareness, client → server: answered with every state.
//!
//! Parsing only slices the frame; the Yjs payloads are decoded by `yrs`
//! later, outside any lock.

use bytes::Bytes;

use super::codec::{ReadError, Reader, write_var_bytes, write_var_str, write_var_uint};

pub const MESSAGE_SYNC: u64 = 0;
pub const MESSAGE_AWARENESS: u64 = 1;
pub const MESSAGE_USER_INFO: u64 = 2;
pub const MESSAGE_QUERY_AWARENESS: u64 = 3;

const SYNC_STEP1: u64 = 0;
const SYNC_STEP2: u64 = 1;
const SYNC_UPDATE: u64 = 2;

/// One awareness entry: a Yjs client id, its clock and its state as JSON
/// (`"null"` when the client left).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwarenessEntry<'a> {
	pub client: u64,
	pub clock: u64,
	pub state: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Incoming<'a> {
	/// The client's state vector; answer with what it lacks (step 2).
	SyncStep1(&'a [u8]),
	/// A Yjs v1 update (sync step 2 or a live update; both are applied).
	Update(&'a [u8]),
	Awareness(Vec<AwarenessEntry<'a>>),
	QueryAwareness,
	/// A type the server does not handle (including `2`, which only the
	/// server sends). Ignored, as the TS server did.
	Other(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
	Malformed(ReadError),
	/// A sync message with a sub-type other than 0, 1, 2.
	UnknownSyncStep(u64),
	/// An awareness update listing more clients than the frame can hold.
	TooManyEntries,
}

impl From<ReadError> for DecodeError {
	fn from(error: ReadError) -> Self {
		Self::Malformed(error)
	}
}

pub fn decode(frame: &[u8]) -> Result<Incoming<'_>, DecodeError> {
	let mut reader = Reader::new(frame);
	match reader.var_uint()? {
		MESSAGE_SYNC => {
			let step = reader.var_uint()?;
			let payload = reader.var_bytes()?;
			match step {
				SYNC_STEP1 => Ok(Incoming::SyncStep1(payload)),
				SYNC_STEP2 | SYNC_UPDATE => Ok(Incoming::Update(payload)),
				other => Err(DecodeError::UnknownSyncStep(other)),
			}
		}
		MESSAGE_AWARENESS => {
			let update = reader.var_bytes()?;
			Ok(Incoming::Awareness(decode_awareness(update)?))
		}
		MESSAGE_QUERY_AWARENESS => Ok(Incoming::QueryAwareness),
		other => Ok(Incoming::Other(other)),
	}
}

/// `awarenessProtocol.encodeAwarenessUpdate`'s layout:
/// `[count, (client, clock, varString(json))*]`.
fn decode_awareness(update: &[u8]) -> Result<Vec<AwarenessEntry<'_>>, DecodeError> {
	let mut reader = Reader::new(update);
	let count = reader.var_uint()?;
	// Each entry takes at least 3 bytes, so a count beyond that is a lie
	// meant to make us reserve memory.
	if count > (reader.remaining() / 3) as u64 {
		return Err(DecodeError::TooManyEntries);
	}
	let mut entries = Vec::with_capacity(count as usize);
	for _ in 0..count {
		entries.push(AwarenessEntry {
			client: reader.var_uint()?,
			clock: reader.var_uint()?,
			state: reader.var_str()?,
		});
	}
	Ok(entries)
}

fn sync_message(step: u64, payload: &[u8]) -> Bytes {
	let mut out = Vec::with_capacity(payload.len() + 8);
	write_var_uint(&mut out, MESSAGE_SYNC);
	write_var_uint(&mut out, step);
	write_var_bytes(&mut out, payload);
	out.into()
}

/// `[0, 0, stateVector]`.
pub fn sync_step1(state_vector: &[u8]) -> Bytes {
	sync_message(SYNC_STEP1, state_vector)
}

/// `[0, 1, update]`, the answer to a step 1.
pub fn sync_step2(update: &[u8]) -> Bytes {
	sync_message(SYNC_STEP2, update)
}

/// `[0, 2, update]`, a live update relayed to the other clients.
pub fn sync_update(update: &[u8]) -> Bytes {
	sync_message(SYNC_UPDATE, update)
}

/// `[1, varUint8Array(awarenessUpdate)]`.
pub fn awareness<'a>(entries: impl ExactSizeIterator<Item = (u64, u64, &'a str)>) -> Bytes {
	let mut update = Vec::new();
	write_var_uint(&mut update, entries.len() as u64);
	for (client, clock, state) in entries {
		write_var_uint(&mut update, client);
		write_var_uint(&mut update, clock);
		write_var_str(&mut update, state);
	}
	let mut out = Vec::with_capacity(update.len() + 6);
	write_var_uint(&mut out, MESSAGE_AWARENESS);
	write_var_bytes(&mut out, &update);
	out.into()
}

/// `[2, varString(json)]`.
pub fn user_info(json: &str) -> Bytes {
	let mut out = Vec::with_capacity(json.len() + 6);
	write_var_uint(&mut out, MESSAGE_USER_INFO);
	write_var_str(&mut out, json);
	out.into()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn decodes_what_y_protocols_sends() {
		// encoding.writeVarUint(e, 0); syncProtocol.writeSyncStep1(e, new Y.Doc())
		assert_eq!(decode(&[0, 0, 1, 0]), Ok(Incoming::SyncStep1(&[0])));
		assert_eq!(decode(&[0, 1, 2, 0, 0]), Ok(Incoming::Update(&[0, 0])));
		assert_eq!(decode(&[0, 2, 2, 0, 0]), Ok(Incoming::Update(&[0, 0])));
		assert_eq!(decode(&[3]), Ok(Incoming::QueryAwareness));
		assert_eq!(decode(&[2, 0]), Ok(Incoming::Other(2)));
	}

	#[test]
	fn awareness_round_trips() {
		let frame = awareness([(7u64, 3u64, r#"{"user":{"name":"a"}}"#)].into_iter());
		let Ok(Incoming::Awareness(entries)) = decode(&frame) else {
			panic!("not awareness");
		};
		assert_eq!(
			entries,
			[AwarenessEntry {
				client: 7,
				clock: 3,
				state: r#"{"user":{"name":"a"}}"#
			}]
		);
	}

	#[test]
	fn outgoing_frames_match_y_protocols() {
		assert_eq!(&sync_step1(&[0])[..], &[0, 0, 1, 0]);
		assert_eq!(&sync_step2(&[0, 0])[..], &[0, 1, 2, 0, 0]);
		assert_eq!(&sync_update(&[0, 0])[..], &[0, 2, 2, 0, 0]);
		assert_eq!(&user_info("{}")[..], &[2, 2, b'{', b'}']);
	}

	#[test]
	fn malformed_frames_are_errors_not_panics() {
		for frame in [
			&[][..],
			&[0],
			&[0, 0],
			&[0, 0, 5, 1],
			&[0, 9, 0],
			&[1],
			&[1, 1],
			&[1, 3, 200, 1, 1],
			&[1, 5, 0xff, 0xff, 0xff, 0xff, 0x0f],
		] {
			assert!(decode(frame).is_err(), "{frame:?}");
		}
		// An awareness count of 2^32 in a 6-byte payload.
		assert_eq!(
			decode(&[1, 6, 255, 255, 255, 255, 15, 0]),
			Err(DecodeError::TooManyEntries)
		);
	}
}
