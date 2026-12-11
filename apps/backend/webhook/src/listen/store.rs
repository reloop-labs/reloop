//! Which `listen` sessions are online, in Redis. Keys and values are the
//! TypeScript ones (`RedisCache("webhook")`), so either runtime can list or
//! check a session the other opened:
//!
//! - `webhook:listen:session:<id>` → session JSON, TTL 45 s
//! - `webhook:listen:org:<org>:<id>` → the same JSON, TTL 45 s
//!
//! TS listed an organization's sessions with `KEYS`, which blocks Redis for
//! a pass over the whole keyspace. This uses incremental `SCAN` (bounded) and
//! one `MGET`, and still finds sessions a TS replica wrote.

use anyhow::Context;
use redis::AsyncCommands;
use reloop_service::cache::Redis;

use super::{LISTEN_SESSION_TTL_SECONDS, ListenSession};

/// Most sessions one listing returns. Streams are capped per organization
/// on each replica, so this is only reached with many replicas.
pub const MAX_LISTED_SESSIONS: usize = 200;
/// Keys asked for per `SCAN` step.
const SCAN_COUNT: usize = 1000;
/// Upper bound on `SCAN` round trips per listing, so a huge keyspace cannot
/// make one request loop for long.
const MAX_SCAN_STEPS: usize = 256;

pub fn session_key(session_id: &str) -> String {
	format!("webhook:listen:session:{session_id}")
}

pub fn org_session_key(organization_id: &str, session_id: &str) -> String {
	format!("webhook:listen:org:{organization_id}:{session_id}")
}

/// `webhook:listen:org:<org>:*` with glob characters in `<org>` escaped, so
/// an id can only ever match its own sessions.
pub fn org_pattern(organization_id: &str) -> String {
	let mut pattern = String::from("webhook:listen:org:");
	for c in organization_id.chars() {
		if matches!(c, '*' | '?' | '[' | ']' | '\\' | '^') {
			pattern.push('\\');
		}
		pattern.push(c);
	}
	pattern.push_str(":*");
	pattern
}

#[derive(Clone)]
pub struct ListenStore {
	redis: Redis,
}

impl ListenStore {
	pub fn new(redis: Redis) -> Self {
		Self { redis }
	}

	/// Writes (or refreshes) both presence keys in one round trip.
	pub async fn save(&self, session: &ListenSession) -> anyhow::Result<()> {
		let json = serde_json::to_string(session)?;
		let mut conn = self.redis.conn().await?;
		let _: () = redis::pipe()
			.set_ex(
				session_key(&session.session_id),
				&json,
				LISTEN_SESSION_TTL_SECONDS,
			)
			.ignore()
			.set_ex(
				org_session_key(&session.organization_id, &session.session_id),
				&json,
				LISTEN_SESSION_TTL_SECONDS,
			)
			.ignore()
			.query_async(&mut conn)
			.await
			.context("saving listen presence")?;
		Ok(())
	}

	pub async fn remove(&self, session: &ListenSession) -> anyhow::Result<()> {
		let mut conn = self.redis.conn().await?;
		let _: () = conn
			.del(&[
				session_key(&session.session_id),
				org_session_key(&session.organization_id, &session.session_id),
			])
			.await
			.context("removing listen presence")?;
		Ok(())
	}

	/// The session, only if it is online and belongs to the organization.
	/// Callers validate `session_id` first.
	pub async fn get(
		&self,
		session_id: &str,
		organization_id: &str,
	) -> anyhow::Result<Option<ListenSession>> {
		let mut conn = self.redis.conn().await?;
		let raw: Option<String> = conn
			.get(session_key(session_id))
			.await
			.context("reading listen presence")?;
		Ok(raw
			.and_then(|raw| serde_json::from_str::<ListenSession>(&raw).ok())
			.filter(|s| s.organization_id == organization_id && s.session_id == session_id))
	}

	/// The organization's online sessions, newest first.
	pub async fn list(&self, organization_id: &str) -> anyhow::Result<Vec<ListenSession>> {
		let mut conn = self.redis.conn().await?;
		let pattern = org_pattern(organization_id);
		let mut keys: Vec<String> = Vec::new();
		let mut cursor: u64 = 0;
		for _ in 0..MAX_SCAN_STEPS {
			let (next, batch): (u64, Vec<String>) = redis::cmd("SCAN")
				.arg(cursor)
				.arg("MATCH")
				.arg(&pattern)
				.arg("COUNT")
				.arg(SCAN_COUNT)
				.query_async(&mut conn)
				.await
				.context("scanning listen presence")?;
			for key in batch {
				if !keys.contains(&key) {
					keys.push(key);
				}
			}
			cursor = next;
			if cursor == 0 || keys.len() >= MAX_LISTED_SESSIONS {
				break;
			}
		}
		keys.truncate(MAX_LISTED_SESSIONS);
		if keys.is_empty() {
			return Ok(Vec::new());
		}
		let values: Vec<Option<String>> = redis::cmd("MGET")
			.arg(&keys)
			.query_async(&mut conn)
			.await
			.context("reading listen presence")?;
		Ok(collect_sessions(organization_id, values))
	}
}

/// Parses, keeps the organization's sessions and sorts newest first (TS:
/// `b.connectedAt.localeCompare(a.connectedAt)`; ISO strings sort by time).
fn collect_sessions(organization_id: &str, values: Vec<Option<String>>) -> Vec<ListenSession> {
	let mut sessions: Vec<ListenSession> = values
		.into_iter()
		.flatten()
		.filter_map(|raw| serde_json::from_str::<ListenSession>(&raw).ok())
		.filter(|s| s.organization_id == organization_id)
		.collect();
	sessions.sort_by(|a, b| b.connected_at.cmp(&a.connected_at));
	sessions
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::listen::{new_session_id, now_iso};

	#[test]
	fn keys_match_the_ts_cache_prefix() {
		assert_eq!(session_key("wls_1"), "webhook:listen:session:wls_1");
		assert_eq!(
			org_session_key("org_1", "wls_1"),
			"webhook:listen:org:org_1:wls_1"
		);
		assert_eq!(org_pattern("org_1"), "webhook:listen:org:org_1:*");
		assert_eq!(
			org_pattern("o*g?[x]\\"),
			r"webhook:listen:org:o\*g\?\[x\]\\:*"
		);
	}

	fn session(org: &str, connected_at: &str) -> ListenSession {
		ListenSession {
			session_id: new_session_id(),
			organization_id: org.into(),
			user_id: "user_1".into(),
			forward_to: None,
			client: None,
			connected_at: connected_at.into(),
			api_key_id: Some(None),
		}
	}

	#[test]
	fn listing_drops_other_orgs_and_garbage_and_sorts_newest_first() {
		let old = session("org_1", "2026-01-01T00:00:00.000Z");
		let new = session("org_1", "2026-02-01T00:00:00.000Z");
		let other = session("org_2", "2026-03-01T00:00:00.000Z");
		let values = vec![
			Some(serde_json::to_string(&old).unwrap()),
			None,
			Some("not json".into()),
			Some(serde_json::to_string(&other).unwrap()),
			Some(serde_json::to_string(&new).unwrap()),
		];
		assert_eq!(collect_sessions("org_1", values), vec![new, old]);
	}

	async fn local_store() -> Option<ListenStore> {
		let url = std::env::var("REDIS_URL")
			.unwrap_or_else(|_| "redis://:reloop123@localhost:6379".into());
		let redis = Redis::open(&url).ok()?;
		if redis.ping().await.is_err() {
			eprintln!("skipping: Redis not reachable");
			return None;
		}
		Some(ListenStore::new(redis))
	}

	/// Against the local stack: save, TTL, get with the org check, SCAN
	/// listing (including a TS-written value) and removal.
	#[tokio::test]
	async fn presence_round_trip_against_redis() {
		let Some(store) = local_store().await else {
			return;
		};
		let org = format!("org_test_{}", cuid2::create_id());
		let mine = ListenSession {
			connected_at: now_iso(),
			..session(&org, "")
		};
		store.save(&mine).await.unwrap();

		let mut conn = store.redis.conn().await.unwrap();
		let ttl: i64 = conn.ttl(session_key(&mine.session_id)).await.unwrap();
		assert!((1..=45).contains(&ttl), "{ttl}");

		// What a TS replica writes (JSON.stringify of its ListenSession).
		let ts_id = new_session_id();
		let ts_json = format!(
			r#"{{"sessionId":"{ts_id}","organizationId":"{org}","userId":"u","forwardTo":null,"client":"cli","connectedAt":"2000-01-01T00:00:00.000Z"}}"#
		);
		let _: () = conn
			.set_ex(org_session_key(&org, &ts_id), &ts_json, 45)
			.await
			.unwrap();

		assert_eq!(
			store.get(&mine.session_id, &org).await.unwrap(),
			Some(mine.clone())
		);
		assert_eq!(
			store.get(&mine.session_id, "org_other").await.unwrap(),
			None
		);

		let listed = store.list(&org).await.unwrap();
		assert_eq!(listed.len(), 2);
		assert_eq!(listed[0], mine);
		assert_eq!(listed[1].session_id, ts_id);
		assert_eq!(listed[1].api_key_id, None);
		assert!(store.list("org_nobody_x").await.unwrap().is_empty());

		store.remove(&mine).await.unwrap();
		let _: () = conn.del(org_session_key(&org, &ts_id)).await.unwrap();
		assert_eq!(store.get(&mine.session_id, &org).await.unwrap(), None);
		assert!(store.list(&org).await.unwrap().is_empty());
	}
}
