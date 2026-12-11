//! Copying a template's collaborative document on duplicate
//! (`duplicate-template.controllers.ts`: `getDoc` then `writeState`).
//!
//! The stored snapshot and pending updates are copied as they are, under the
//! new template's keys and with the TS TTLs. Replaying them gives the same
//! document as the TS merge, without decoding Yjs here. The format is owned
//! by `collab::persistence`; keep the keys and TTLs in sync with it.

use reloop_service::cache::Redis;

const DOC_TTL_SECONDS: u64 = 60 * 60 * 24 * 90;
const UPDATES_TTL_SECONDS: u64 = 60 * 60 * 24 * 30;

fn doc_key(name: &str) -> String {
	format!("yjsdoc:{name}")
}

fn updates_key(name: &str) -> String {
	format!("yjsupd:{name}")
}

/// Copies `from`'s document to `to`. Nothing happens when `from` has no
/// snapshot (TS `getDoc` returned null then). `true` when a copy was made.
pub async fn copy(redis: &Redis, from: &str, to: &str) -> anyhow::Result<bool> {
	let mut conn = redis.conn().await?;
	let (snapshot, updates): (Option<String>, Option<String>) = redis::cmd("MGET")
		.arg(doc_key(from))
		.arg(updates_key(from))
		.query_async(&mut conn)
		.await?;
	let Some(snapshot) = snapshot.filter(|s| !s.is_empty()) else {
		return Ok(false);
	};
	let mut pipe = redis::pipe();
	pipe.atomic()
		.cmd("SET")
		.arg(doc_key(to))
		.arg(snapshot)
		.arg("EX")
		.arg(DOC_TTL_SECONDS)
		.ignore();
	if let Some(updates) = updates.filter(|u| !u.is_empty() && u != "[]") {
		pipe.cmd("SET")
			.arg(updates_key(to))
			.arg(updates)
			.arg("EX")
			.arg(UPDATES_TTL_SECONDS)
			.ignore();
	}
	let () = pipe.query_async(&mut conn).await?;
	Ok(true)
}
