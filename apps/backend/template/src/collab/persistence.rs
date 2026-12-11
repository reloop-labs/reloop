//! Yjs documents in Redis, byte-compatible with the TS service
//! (`apps/backend/template/src/utils/persistence.ts`), which reads the same
//! keys during and after the cutover:
//!
//! - `yjsdoc:<templateId>`: base64 of a Yjs v1 state update, TTL 90 days.
//! - `yjsupd:<templateId>`: a JSON array of base64 v1 updates
//!   (`["AQ..","AQ.."]`), TTL 30 days, folded into `yjsdoc` every 100
//!   entries.
//!
//! Appends and compaction run the TS service's Lua scripts verbatim: an
//! append is one atomic string edit, and compaction is a compare-and-swap
//! that keeps updates appended after it read the list. Unlike the TS
//! version, nothing here drops data it cannot read: a value that does not
//! decode fails the load (the room is refused) or the compaction (the keys
//! are left as they are), instead of being skipped and later overwritten.

use std::panic::{AssertUnwindSafe, catch_unwind};

use anyhow::{Context, anyhow, bail};
use base64::{
	Engine,
	engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig, general_purpose::STANDARD},
};
use reloop_service::cache::Redis;
use yrs::{Doc, ReadTxn, StateVector, Transact, Update, updates::decoder::Decode};

pub const MAX_UPDATES_BEFORE_COMPACT: usize = 100;
pub const DOC_TTL_SECONDS: u64 = 60 * 60 * 24 * 90;
pub const UPDATES_TTL_SECONDS: u64 = 60 * 60 * 24 * 30;
const COMPACT_ATTEMPTS: usize = 5;

/// Copied from `persistence.ts` (`APPEND_UPDATE_LUA`); keep them identical.
const APPEND_UPDATE_LUA: &str = r#"
local cur = redis.call('GET', KEYS[1])
local item = '"' .. ARGV[1] .. '"'
local nextv
if (not cur) or cur == '[]' or string.sub(cur, -1) ~= ']' then
  nextv = '[' .. item .. ']'
else
  nextv = string.sub(cur, 1, -2) .. ',' .. item .. ']'
end
redis.call('SET', KEYS[1], nextv, 'EX', tonumber(ARGV[2]))
local _, commas = string.gsub(nextv, ',', '')
return commas + 1
"#;

/// Copied from `persistence.ts` (`COMPACT_LUA`); keep them identical.
const COMPACT_LUA: &str = r#"
local doc = redis.call('GET', KEYS[1]) or ''
if doc ~= ARGV[1] then return 0 end
local cur = redis.call('GET', KEYS[2]) or ''
local seen = ARGV[2]
local rest = ''
if seen ~= '' and seen ~= '[]' then
  local prefix = string.sub(seen, 1, -2)
  if string.sub(cur, 1, #prefix) ~= prefix then return 0 end
  local tail = string.sub(cur, #prefix + 1)
  if tail ~= ']' then rest = '[' .. string.sub(tail, 2) end
else
  if cur ~= '' and cur ~= '[]' then rest = cur end
end
redis.call('SET', KEYS[1], ARGV[3], 'EX', tonumber(ARGV[4]))
if rest == '' then
  redis.call('DEL', KEYS[2])
else
  redis.call('SET', KEYS[2], rest, 'EX', tonumber(ARGV[5]))
end
return 1
"#;

pub fn doc_key(name: &str) -> String {
	format!("yjsdoc:{name}")
}

pub fn updates_key(name: &str) -> String {
	format!("yjsupd:{name}")
}

/// Node's `Buffer.from(s, "base64")` accepts missing padding; so do we.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
	&base64::alphabet::STANDARD,
	GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

pub fn encode(update: &[u8]) -> String {
	STANDARD.encode(update)
}

pub fn decode(value: &str) -> anyhow::Result<Vec<u8>> {
	// Older writers went through `RedisCache`, which stores strings raw; a
	// JSON-quoted value is accepted too, as Node's lenient decoder did.
	let value = value.trim();
	let value = value
		.strip_prefix('"')
		.and_then(|v| v.strip_suffix('"'))
		.unwrap_or(value);
	Ok(LENIENT.decode(value)?)
}

/// The stored values as raw strings, exactly as read (compaction compares
/// against them).
#[derive(Debug, Default, Clone)]
pub struct Stored {
	pub snapshot: Option<String>,
	pub updates: Option<String>,
}

impl Stored {
	/// Snapshot first, then the updates in order. Fails on anything that is
	/// not base64 in a JSON array of strings.
	pub fn decode(&self) -> anyhow::Result<Vec<Vec<u8>>> {
		let mut parts = Vec::new();
		if let Some(snapshot) = self.snapshot.as_deref().filter(|s| !s.is_empty()) {
			parts.push(decode(snapshot).context("yjsdoc is not base64")?);
		}
		for (i, update) in self.update_list()?.iter().enumerate() {
			parts.push(decode(update).with_context(|| format!("yjsupd[{i}] is not base64"))?);
		}
		Ok(parts)
	}

	pub fn update_list(&self) -> anyhow::Result<Vec<String>> {
		match self.updates.as_deref().filter(|s| !s.is_empty()) {
			None => Ok(Vec::new()),
			Some(raw) => serde_json::from_str(raw).context("yjsupd is not a JSON array of strings"),
		}
	}
}

pub async fn read(redis: &Redis, name: &str) -> anyhow::Result<Stored> {
	let mut conn = redis.conn().await?;
	let (snapshot, updates): (Option<String>, Option<String>) = redis::cmd("MGET")
		.arg(doc_key(name))
		.arg(updates_key(name))
		.query_async(&mut conn)
		.await?;
	Ok(Stored { snapshot, updates })
}

/// Appends one update; returns the list's new length.
pub async fn append(redis: &Redis, name: &str, update: &[u8]) -> anyhow::Result<usize> {
	let mut conn = redis.conn().await?;
	let length: i64 = redis::Script::new(APPEND_UPDATE_LUA)
		.key(updates_key(name))
		.arg(encode(update))
		.arg(UPDATES_TTL_SECONDS)
		.invoke_async(&mut conn)
		.await?;
	Ok(usize::try_from(length).unwrap_or(0))
}

pub enum Compacted {
	Done,
	/// Another writer kept changing the keys; nothing was lost, the next
	/// compaction tries again.
	Contended,
}

/// Folds the update list into the snapshot. `live` is the room's full state;
/// the stored snapshot and updates are merged in as well (Yjs updates are
/// idempotent), so updates written by another instance are never lost.
pub async fn compact(
	redis: &Redis,
	name: &str,
	live: Option<Vec<u8>>,
) -> anyhow::Result<Compacted> {
	let mut conn = redis.conn().await?;
	let script = redis::Script::new(COMPACT_LUA);
	for _ in 0..COMPACT_ATTEMPTS {
		let stored = read(redis, name).await?;
		let mut parts = stored.decode()?;
		if let Some(live) = &live {
			parts.push(live.clone());
		}
		let merged = tokio::task::spawn_blocking(move || merge(&parts))
			.await
			.map_err(|e| anyhow!("merge task failed: {e}"))??;
		let ok: i64 = script
			.key(doc_key(name))
			.key(updates_key(name))
			.arg(stored.snapshot.as_deref().unwrap_or(""))
			.arg(stored.updates.as_deref().unwrap_or(""))
			.arg(encode(&merged))
			.arg(DOC_TTL_SECONDS)
			.arg(UPDATES_TTL_SECONDS)
			.invoke_async(&mut conn)
			.await?;
		if ok == 1 {
			return Ok(Compacted::Done);
		}
	}
	Ok(Compacted::Contended)
}

pub async fn delete(redis: &Redis, name: &str) -> anyhow::Result<()> {
	let mut conn = redis.conn().await?;
	let _: i64 = redis::cmd("DEL")
		.arg(doc_key(name))
		.arg(updates_key(name))
		.query_async(&mut conn)
		.await?;
	Ok(())
}

/// Applies `updates` to `doc` in one transaction. Never panics: `yrs` has
/// panicked on malformed input before, and these bytes come from clients.
pub fn apply_all(doc: &Doc, updates: &[Vec<u8>]) -> anyhow::Result<()> {
	let decoded = updates
		.iter()
		.enumerate()
		.map(|(i, bytes)| decode_update(bytes).with_context(|| format!("update {i}")))
		.collect::<anyhow::Result<Vec<_>>>()?;
	catch_unwind(AssertUnwindSafe(|| {
		let mut txn = doc.transact_mut();
		for update in decoded {
			txn.apply_update(update)?;
		}
		Ok::<_, yrs::error::UpdateError>(())
	}))
	.map_err(|_| anyhow!("yrs panicked applying an update"))??;
	Ok(())
}

/// One state update holding everything in `updates` (pending structs
/// included, so nothing waiting on a missing dependency is dropped).
pub fn merge(updates: &[Vec<u8>]) -> anyhow::Result<Vec<u8>> {
	let doc = Doc::new();
	apply_all(&doc, updates)?;
	catch_unwind(AssertUnwindSafe(|| {
		doc.transact()
			.encode_state_as_update_v1(&StateVector::default())
	}))
	.map_err(|_| anyhow!("yrs panicked encoding a document"))
}

/// Several incremental updates as one (`Y.mergeUpdates`), for appending a
/// batch in one write. Unlike [`merge`] it needs no document, so updates
/// that depend on earlier ones stay intact.
pub fn merge_incremental(updates: &[Vec<u8>]) -> anyhow::Result<Vec<u8>> {
	match catch_unwind(|| yrs::merge_updates_v1(updates)) {
		Ok(Ok(merged)) => Ok(merged),
		Ok(Err(e)) => bail!("could not merge updates: {e}"),
		Err(_) => bail!("yrs panicked merging updates"),
	}
}

pub fn decode_update(bytes: &[u8]) -> anyhow::Result<Update> {
	match catch_unwind(|| Update::decode_v1(bytes)) {
		Ok(Ok(update)) => Ok(update),
		Ok(Err(e)) => bail!("not a Yjs v1 update: {e}"),
		Err(_) => bail!("yrs panicked decoding an update"),
	}
}

pub fn decode_state_vector(bytes: &[u8]) -> anyhow::Result<StateVector> {
	match catch_unwind(|| StateVector::decode_v1(bytes)) {
		Ok(Ok(sv)) => Ok(sv),
		Ok(Err(e)) => bail!("not a Yjs state vector: {e}"),
		Err(_) => bail!("yrs panicked decoding a state vector"),
	}
}

#[cfg(test)]
mod tests {
	use yrs::{GetString, Text};

	use super::*;

	fn text_update(client: u64, s: &str) -> Vec<u8> {
		let doc = Doc::with_client_id(client);
		let text = doc.get_or_insert_text("t");
		let mut txn = doc.transact_mut();
		text.push(&mut txn, s);
		txn.encode_update_v1()
	}

	#[test]
	fn base64_is_nodes() {
		assert_eq!(encode(&[1, 2, 3, 4]), "AQIDBA==");
		assert_eq!(decode("AQIDBA==").unwrap(), [1, 2, 3, 4]);
		assert_eq!(decode("AQIDBA").unwrap(), [1, 2, 3, 4]);
		assert_eq!(decode("\"AQIDBA==\"").unwrap(), [1, 2, 3, 4]);
		assert!(decode("not base64!").is_err());
	}

	#[test]
	fn stored_values_decode_in_order_and_fail_closed() {
		let stored = Stored {
			snapshot: Some(encode(&[1])),
			updates: Some(format!(r#"["{}","{}"]"#, encode(&[2]), encode(&[3]))),
		};
		assert_eq!(stored.decode().unwrap(), [vec![1], vec![2], vec![3]]);
		for bad in ["[1,2]", "{", r#"["!!"]"#] {
			let stored = Stored {
				snapshot: None,
				updates: Some(bad.into()),
			};
			assert!(stored.decode().is_err(), "{bad}");
		}
		assert!(Stored::default().decode().unwrap().is_empty());
	}

	#[test]
	fn merge_keeps_every_update_and_is_idempotent() {
		let a = text_update(1, "hello ");
		let b = text_update(2, "world");
		let merged = merge(&[a.clone(), b.clone(), a.clone()]).unwrap();
		let doc = Doc::new();
		apply_all(&doc, &[merged]).unwrap();
		let text = doc.get_or_insert_text("t").get_string(&doc.transact());
		assert!(text.contains("hello ") && text.contains("world"), "{text}");
	}

	#[test]
	fn incremental_merge_keeps_dependent_updates() {
		let doc = Doc::with_client_id(7);
		let text = doc.get_or_insert_text("t");
		let mut updates = Vec::new();
		for word in ["a", "b", "c"] {
			let mut txn = doc.transact_mut();
			text.push(&mut txn, word);
			updates.push(txn.encode_update_v1());
		}
		// The first update alone is stored; the rest arrive as one batch.
		let batch = merge_incremental(&updates[1..]).unwrap();
		let replica = Doc::new();
		apply_all(&replica, &[updates[0].clone(), batch]).unwrap();
		let text = replica
			.get_or_insert_text("t")
			.get_string(&replica.transact());
		assert_eq!(text, "abc");
	}

	#[test]
	fn garbage_updates_are_errors() {
		for bytes in [&[][..], &[0xff; 4], &[1, 200, 200, 200, 200, 1, 0]] {
			assert!(merge(&[bytes.to_vec()]).is_err(), "{bytes:?}");
		}
	}
}
