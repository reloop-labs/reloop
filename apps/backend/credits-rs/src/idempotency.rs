//! Short-term dedupe in Redis (`SET NX`), a port of `lib/idempotency.ts`.
//! Keys live under the `credits:` prefix as in TS (`credits:polar-webhook:<id>`,
//! `credits:email-sent:<emailLogId>`), so both runtimes share them during a
//! cutover. A Redis outage fails open: the handlers stay idempotent on their
//! own data (grants keyed on the order id, refunds on the cumulative amount,
//! periods that only move forward), so a missed dedupe costs a no-op, never
//! a double grant.

use std::future::Future;

use reloop_service::cache::RedisCache;

/// Redis prefix and default TTL of the TS `RedisCache("credits", 86_400)`.
pub const REDIS_PREFIX: &str = "credits";
pub const REDIS_DEFAULT_TTL_SECONDS: u64 = 86_400;

/// Polar signs deliveries for ±5 minutes; keep ids far longer than that.
pub const WEBHOOK_DONE_TTL_SECONDS: u64 = 7 * 24 * 60 * 60;
/// How long one attempt may hold a delivery before a retry may take over.
pub const WEBHOOK_PROCESSING_TTL_SECONDS: u64 = 5 * 60;
/// Bus events are deduped for as long as a publisher could resend them.
pub const BUS_EVENT_TTL_SECONDS: u64 = 7 * 24 * 60 * 60;

/// The store behind the dedupe, a trait so tests can make it fail.
pub trait DedupeStore: Send + Sync {
	/// `SET NX EX`; true when this call created the key.
	fn set_if_absent(
		&self,
		key: &str,
		value: &str,
		ttl_seconds: u64,
	) -> impl Future<Output = anyhow::Result<bool>> + Send;
	fn get(&self, key: &str) -> impl Future<Output = anyhow::Result<Option<String>>> + Send;
	fn set(
		&self,
		key: &str,
		value: &str,
		ttl_seconds: u64,
	) -> impl Future<Output = anyhow::Result<()>> + Send;
	fn delete(&self, key: &str) -> impl Future<Output = anyhow::Result<()>> + Send;
}

impl DedupeStore for RedisCache {
	async fn set_if_absent(
		&self,
		key: &str,
		value: &str,
		ttl_seconds: u64,
	) -> anyhow::Result<bool> {
		self.claim_with(key, value, ttl_seconds).await
	}
	async fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
		self.get_raw(key).await
	}
	async fn set(&self, key: &str, value: &str, ttl_seconds: u64) -> anyhow::Result<()> {
		self.set_raw(key, value, ttl_seconds).await
	}
	async fn delete(&self, key: &str) -> anyhow::Result<()> {
		self.delete_strict(key).await
	}
}

/// Outcome of [`claim_webhook_delivery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookClaim {
	/// This attempt holds the delivery; complete or release `key`.
	Claimed { key: String },
	/// Already applied (a replay or duplicate): answer 2xx, do nothing.
	Done,
	/// Another attempt holds it: answer non-2xx so Polar retries later.
	InProgress,
	/// Redis is down: process without dedupe.
	Unavailable,
}

pub fn webhook_key(webhook_id: &str) -> String {
	format!("polar-webhook:{webhook_id}")
}

/// `claimWebhookDelivery`: claim a Polar delivery by its `webhook-id`.
pub async fn claim_webhook_delivery(store: &impl DedupeStore, webhook_id: &str) -> WebhookClaim {
	let key = webhook_key(webhook_id);
	let result = async {
		if store
			.set_if_absent(&key, "processing", WEBHOOK_PROCESSING_TTL_SECONDS)
			.await?
		{
			return anyhow::Ok(WebhookClaim::Claimed { key: key.clone() });
		}
		Ok(match store.get(&key).await?.as_deref() {
			Some("done") => WebhookClaim::Done,
			_ => WebhookClaim::InProgress,
		})
	}
	.await;
	result.unwrap_or_else(|error| {
		tracing::warn!(error = %format!("{error:#}"), "Polar webhook dedupe unavailable; processing without it");
		WebhookClaim::Unavailable
	})
}

/// `completeWebhookDelivery`: remember the delivery as applied.
pub async fn complete_webhook_delivery(store: &impl DedupeStore, key: &str) {
	if let Err(error) = store.set(key, "done", WEBHOOK_DONE_TTL_SECONDS).await {
		tracing::warn!(error = %format!("{error:#}"), "Failed to record processed Polar webhook");
	}
}

/// `releaseWebhookDelivery`: let Polar's retry run again after a failure.
pub async fn release_webhook_delivery(store: &impl DedupeStore, key: &str) {
	if let Err(error) = store.delete(key).await {
		tracing::warn!(error = %format!("{error:#}"), "Failed to release Polar webhook claim");
	}
}

/// `claimBusEvent`: false only when the event was already claimed; a Redis
/// failure returns true so the database-level check still runs.
pub async fn claim_bus_event(store: &impl DedupeStore, key: &str) -> bool {
	match store.set_if_absent(key, "1", BUS_EVENT_TTL_SECONDS).await {
		Ok(created) => created,
		Err(error) => {
			tracing::warn!(error = %format!("{error:#}"), "Bus event dedupe unavailable");
			true
		}
	}
}

/// Release a bus-event claim so a redelivery can retry (best effort).
pub async fn release_bus_event(store: &impl DedupeStore, key: &str) {
	if let Err(error) = store.delete(key).await {
		tracing::warn!(error = %format!("{error:#}"), "Failed to release bus event claim");
	}
}

#[cfg(test)]
pub mod tests {
	use std::{collections::HashMap, sync::Mutex};

	use super::*;

	/// In-memory store; `fail` makes every call error.
	#[derive(Default)]
	pub struct MemoryStore {
		pub values: Mutex<HashMap<String, String>>,
		pub fail: bool,
	}

	impl DedupeStore for MemoryStore {
		async fn set_if_absent(&self, key: &str, value: &str, _: u64) -> anyhow::Result<bool> {
			anyhow::ensure!(!self.fail, "down");
			let mut values = self.values.lock().unwrap();
			if values.contains_key(key) {
				return Ok(false);
			}
			values.insert(key.into(), value.into());
			Ok(true)
		}
		async fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
			anyhow::ensure!(!self.fail, "down");
			Ok(self.values.lock().unwrap().get(key).cloned())
		}
		async fn set(&self, key: &str, value: &str, _: u64) -> anyhow::Result<()> {
			anyhow::ensure!(!self.fail, "down");
			self.values.lock().unwrap().insert(key.into(), value.into());
			Ok(())
		}
		async fn delete(&self, key: &str) -> anyhow::Result<()> {
			anyhow::ensure!(!self.fail, "down");
			self.values.lock().unwrap().remove(key);
			Ok(())
		}
	}

	#[tokio::test]
	async fn webhook_claims_go_claimed_in_progress_done() {
		let store = MemoryStore::default();
		let claim = claim_webhook_delivery(&store, "wh_1").await;
		let WebhookClaim::Claimed { key } = claim else {
			panic!("{claim:?}");
		};
		assert_eq!(key, "polar-webhook:wh_1");
		assert_eq!(
			claim_webhook_delivery(&store, "wh_1").await,
			WebhookClaim::InProgress
		);
		complete_webhook_delivery(&store, &key).await;
		assert_eq!(
			claim_webhook_delivery(&store, "wh_1").await,
			WebhookClaim::Done
		);
	}

	#[tokio::test]
	async fn released_webhooks_can_be_claimed_again() {
		let store = MemoryStore::default();
		let WebhookClaim::Claimed { key } = claim_webhook_delivery(&store, "wh_2").await else {
			panic!();
		};
		release_webhook_delivery(&store, &key).await;
		assert!(matches!(
			claim_webhook_delivery(&store, "wh_2").await,
			WebhookClaim::Claimed { .. }
		));
	}

	#[tokio::test]
	async fn redis_outages_fail_open() {
		let store = MemoryStore {
			fail: true,
			..Default::default()
		};
		assert_eq!(
			claim_webhook_delivery(&store, "wh_3").await,
			WebhookClaim::Unavailable
		);
		assert!(claim_bus_event(&store, "email-sent:x").await);
	}

	#[tokio::test]
	async fn bus_events_are_claimed_once() {
		let store = MemoryStore::default();
		assert!(claim_bus_event(&store, "email-sent:l1").await);
		assert!(!claim_bus_event(&store, "email-sent:l1").await);
		release_bus_event(&store, "email-sent:l1").await;
		assert!(claim_bus_event(&store, "email-sent:l1").await);
	}
}
