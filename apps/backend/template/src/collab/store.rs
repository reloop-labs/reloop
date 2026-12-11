//! [`RoomStore`] for [`Hub`]: what the TS service's hidden `/rooms` and
//! `/docs` admin routes (`routes/ai/rooms.rs`) read and change. The routes
//! check that the template is in the caller's organization before any of
//! these run; [`RoomStore::live_rooms`] is scoped by organization here too.

use std::time::SystemTime;

use reloop_service::cache::Redis;

use super::{
	persistence::{self, Compacted},
	room::{Hub, Room},
};
use crate::routes::ai::rooms::{LiveRoom, RoomStore};

/// `EXISTS` commands per pipeline round trip.
const EXISTS_CHUNK: usize = 500;

fn live(room: &Room) -> Option<LiveRoom> {
	let (clients, last_activity) = room.activity()?;
	Some(LiveRoom {
		name: room.name.to_string(),
		clients,
		last_activity: SystemTime::now()
			.checked_sub(last_activity.elapsed())
			.unwrap_or(SystemTime::UNIX_EPOCH),
	})
}

impl RoomStore for Hub {
	fn live_rooms(&self, organization_id: &str) -> Vec<LiveRoom> {
		self.of_organization(organization_id)
			.iter()
			.filter_map(|room| live(room))
			.collect()
	}

	fn live_room(&self, name: &str) -> Option<LiveRoom> {
		self.find(name).and_then(|room| live(&room))
	}

	fn export_live(&self, name: &str) -> Option<(Vec<u8>, usize)> {
		self.find(name)?.full_state()
	}

	async fn export_stored(&self, redis: &Redis, name: &str) -> anyhow::Result<Option<Vec<u8>>> {
		let stored = persistence::read(redis, name).await?;
		if stored.snapshot.as_deref().is_none_or(str::is_empty) {
			return Ok(None);
		}
		let parts = stored.decode()?;
		let merged = tokio::task::spawn_blocking(move || persistence::merge(&parts)).await??;
		Ok(Some(merged))
	}

	async fn save(&self, redis: &Redis, name: &str) -> anyhow::Result<bool> {
		let Some((state, _)) = self.export_live(name) else {
			return Ok(false);
		};
		match persistence::compact(redis, name, Some(state)).await? {
			Compacted::Done => Ok(true),
			Compacted::Contended => anyhow::bail!("compaction contended; retry"),
		}
	}

	async fn existing_docs(&self, redis: &Redis, names: &[String]) -> anyhow::Result<Vec<String>> {
		let mut found = Vec::new();
		if names.is_empty() {
			return Ok(found);
		}
		let mut conn = redis.conn().await?;
		for chunk in names.chunks(EXISTS_CHUNK) {
			let mut pipe = redis::pipe();
			for name in chunk {
				pipe.cmd("EXISTS").arg(persistence::doc_key(name));
			}
			let exists: Vec<i64> = pipe.query_async(&mut conn).await?;
			found.extend(
				chunk
					.iter()
					.zip(exists)
					.filter(|(_, n)| *n > 0)
					.map(|(name, _)| name.clone()),
			);
		}
		Ok(found)
	}

	async fn delete_doc(&self, redis: &Redis, name: &str) -> anyhow::Result<()> {
		self.template_deleted(redis, name).await
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use reloop_service::ws::WsConfig;
	use tokio::sync::{mpsc, watch};
	use yrs::{Doc, GetString, ReadTxn, Text, Transact};

	use super::*;
	use crate::collab::room::{Client, Close, Limits};

	fn hub() -> Arc<Hub> {
		Hub::new(WsConfig::with_origins([]), Limits::default())
	}

	fn doc_with(text: &str) -> Doc {
		let doc = Doc::new();
		let t = doc.get_or_insert_text("t");
		t.push(&mut doc.transact_mut(), text);
		doc
	}

	fn text_of(update: &[u8]) -> String {
		let doc = Doc::new();
		persistence::apply_all(&doc, &[update.to_vec()]).unwrap();
		doc.get_or_insert_text("t").get_string(&doc.transact())
	}

	/// The local Redis, or `None` (the test is skipped) when it is down.
	async fn redis() -> Option<Redis> {
		let url = std::env::var("REDIS_URL")
			.unwrap_or_else(|_| "redis://:reloop123@localhost:6379".into());
		let redis = Redis::open(&url).ok()?;
		match redis.ping().await {
			Ok(()) => Some(redis),
			Err(_) => {
				eprintln!("Redis unavailable; skipping");
				None
			}
		}
	}

	fn unique(prefix: &str) -> String {
		let nanos = SystemTime::now()
			.duration_since(SystemTime::UNIX_EPOCH)
			.unwrap()
			.as_nanos();
		format!("{prefix}_storetest_{nanos}")
	}

	#[test]
	fn live_rooms_are_scoped_to_the_organization() {
		let hub = hub();
		hub.insert_loaded("tmpl_a", "org_1", doc_with("a"));
		hub.insert_loaded("tmpl_b", "org_2", doc_with("b"));
		let rooms = hub.live_rooms("org_1");
		assert_eq!(rooms.len(), 1);
		assert_eq!(rooms[0].name, "tmpl_a");
		assert_eq!(rooms[0].clients, 0);
		assert!(rooms[0].last_activity <= SystemTime::now());
		assert!(hub.live_rooms("org_3").is_empty());
		assert!(hub.live_room("tmpl_b").is_some());
		assert!(hub.live_room("tmpl_missing").is_none());
	}

	#[test]
	fn export_live_is_the_whole_document() {
		let hub = hub();
		hub.insert_loaded("tmpl_a", "org_1", doc_with("hello"));
		let (update, clients) = hub.export_live("tmpl_a").unwrap();
		assert_eq!(clients, 0);
		assert_eq!(text_of(&update), "hello");
		assert!(hub.export_live("tmpl_missing").is_none());
	}

	#[tokio::test]
	async fn export_stored_save_docs_and_delete() {
		let Some(redis) = redis().await else {
			return;
		};
		let hub = hub();
		let name = unique("tmpl_s");
		let other = unique("tmpl_o");

		// Nothing stored yet; an update list alone is not a document (TS).
		assert!(hub.export_stored(&redis, &name).await.unwrap().is_none());
		persistence::append(&redis, &name, &{
			let d = doc_with("x");
			d.transact()
				.encode_state_as_update_v1(&yrs::StateVector::default())
		})
		.await
		.unwrap();
		assert!(hub.export_stored(&redis, &name).await.unwrap().is_none());

		// Saving a room that is not live does nothing.
		assert!(!hub.save(&redis, &name).await.unwrap());

		// Saving a live room writes the snapshot, merged with what was stored.
		let room = hub.insert_loaded(&name, "org_1", doc_with("live"));
		assert!(hub.save(&redis, &name).await.unwrap());
		let stored = hub.export_stored(&redis, &name).await.unwrap().unwrap();
		let text = text_of(&stored);
		assert!(text.contains("live") && text.contains('x'), "{text}");

		let docs = hub
			.existing_docs(&redis, &[other.clone(), name.clone()])
			.await
			.unwrap();
		assert_eq!(docs, std::slice::from_ref(&name));
		assert!(hub.existing_docs(&redis, &[]).await.unwrap().is_empty());

		// Deleting closes the room's sockets and removes both keys.
		let (tx, _rx) = mpsc::channel(4);
		let (kick, kicked) = watch::channel(None);
		assert!(Hub::admit_for_test(&room, 1, Client { tx, kick }));
		hub.delete_doc(&redis, &name).await.unwrap();
		assert_eq!(*kicked.borrow(), Some(Close::DELETED));
		assert!(hub.live_room(&name).is_none());
		assert!(hub.export_stored(&redis, &name).await.unwrap().is_none());
		assert!(
			persistence::read(&redis, &name)
				.await
				.unwrap()
				.updates
				.is_none()
		);
	}
}
