//! API key validation, generation and credential cache eviction. Cache
//! entries are keyed by the hashed secret and shared with the Bun services
//! (`@reloop/auth/apikey`), so revocation on either side evicts on both.

use std::time::Duration;

use anyhow::Context;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgExecutor, PgPool};
use tokio::time::Instant;

use super::keys::{
	API_KEY_PREFIX, api_key_credential_cache_key, api_key_credential_id_index_key,
	is_plausible_api_key_shape, sha256_hex,
};
use super::user::is_user_banned;
use crate::cache::RedisCache;

pub const API_KEY_CREDENTIAL_CACHE_TTL_SECONDS: u64 = 30 * 24 * 60 * 60;
/// When [`revoke`] evicts a credential again, counted from the revoke.
pub const FOLLOW_UP_EVICTIONS: [Duration; 2] = [Duration::from_secs(3), Duration::from_secs(30)];
/// Random bytes in a generated key (`API_KEY_LENGTH` in TypeScript).
pub const API_KEY_SECRET_BYTES: usize = 20;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct CredentialEntry {
	user_id: String,
	organization_id: String,
	api_key_id: String,
	/// Absolute expiry in unix ms; `None` never expires. Missing on legacy rows.
	#[serde(default)]
	expires_at_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct ApiKeyValidation {
	pub user_id: String,
	pub organization_id: String,
	pub api_key_id: String,
}

impl From<CredentialEntry> for ApiKeyValidation {
	fn from(entry: CredentialEntry) -> Self {
		Self {
			user_id: entry.user_id,
			organization_id: entry.organization_id,
			api_key_id: entry.api_key_id,
		}
	}
}

fn now_ms() -> i64 {
	Utc::now().timestamp_millis()
}

fn is_expired(expires_at_ms: Option<i64>, now_ms: i64) -> bool {
	expires_at_ms.is_some_and(|ms| ms <= now_ms)
}

/// Reverse index payload: `{ hashedKey }`, or a bare string on legacy rows.
fn parse_reverse_entry(value: Option<Value>) -> Option<String> {
	match value? {
		Value::String(hashed) => Some(hashed),
		Value::Object(map) => map.get("hashedKey")?.as_str().map(str::to_string),
		_ => None,
	}
}

/// A new secret: `rl_prod_` + base64url (unpadded) of 20 bytes from the
/// thread-local CSPRNG (ChaCha seeded by the OS), 35 characters in all, like
/// `generateApiKey` in `@reloop/auth/apikey/helpers`.
pub fn generate_api_key() -> String {
	let secret: [u8; API_KEY_SECRET_BYTES] = rand::random();
	format!("{API_KEY_PREFIX}_{}", URL_SAFE_NO_PAD.encode(secret))
}

/// The displayable prefix stored in `apikey.start` (`key.substring(0, 17)`).
pub fn key_start(key: &str) -> String {
	key.chars().take(17).collect()
}

/// What the `apikey.key` column and the credential cache are keyed by.
pub fn hash_api_key(key: &str) -> String {
	sha256_hex(key)
}

/// Evicts a credential by its hashed secret, and its reverse index. Fails
/// closed: an error means the credential may still authenticate, so callers
/// that revoke must surface it.
pub async fn invalidate(cache: &RedisCache, hashed_key: &str) -> anyhow::Result<()> {
	let key = api_key_credential_cache_key(hashed_key);
	// Read loosely (not as `CredentialEntry`) so a partial entry with an
	// `apiKeyId` still gets its reverse index removed, as in TypeScript.
	let entry: Option<Value> = cache.get(&key).await;
	strict_delete(cache, &key).await?;
	let api_key_id = entry
		.as_ref()
		.and_then(|entry| entry.get("apiKeyId"))
		.and_then(Value::as_str)
		.filter(|id| !id.is_empty());
	if let Some(api_key_id) = api_key_id {
		strict_delete(cache, &api_key_credential_id_index_key(api_key_id)).await?;
	}
	Ok(())
}

/// Evicts a credential when only its id is known (e.g. the row is already
/// deleted or rotated), through the reverse index written with every cached
/// credential. Without an index there is nothing cached to evict: entries
/// older than the index expire by TTL.
pub async fn invalidate_by_api_key_id(cache: &RedisCache, api_key_id: &str) -> anyhow::Result<()> {
	let index_key = api_key_credential_id_index_key(api_key_id);
	let Some(hashed_key) = parse_reverse_entry(cache.get(&index_key).await) else {
		return Ok(());
	};
	invalidate(cache, &hashed_key).await?;
	// The index outlives a primary entry that was already gone.
	strict_delete(cache, &index_key).await
}

/// Clears a revoked (disabled, deleted or rotated) credential from the cache:
/// `hashed_key` when it is known, and whatever the id index points at. Fails
/// closed like [`invalidate`], so the caller can report a retryable error.
///
/// Every revoke must go through here. A validator (Rust or Bun) that read the
/// row just before the revoke committed can still write the old secret to the
/// cache just after this eviction, where it would live for 30 days. So the
/// same eviction runs again in the background after each of
/// [`FOLLOW_UP_EVICTIONS`]; those are best-effort and only logged.
pub async fn revoke(
	cache: &RedisCache,
	hashed_key: Option<&str>,
	api_key_id: &str,
) -> anyhow::Result<()> {
	revoke_with_follow_ups(cache, hashed_key, api_key_id, &FOLLOW_UP_EVICTIONS).await
}

async fn revoke_with_follow_ups(
	cache: &RedisCache,
	hashed_key: Option<&str>,
	api_key_id: &str,
	follow_ups: &'static [Duration],
) -> anyhow::Result<()> {
	// Scheduled first: even when this eviction fails, the follow-ups help.
	let started = Instant::now();
	let (task_cache, task_hash, task_id) = (
		cache.clone(),
		hashed_key.map(str::to_string),
		api_key_id.to_string(),
	);
	tokio::spawn(async move {
		for delay in follow_ups {
			tokio::time::sleep_until(started + *delay).await;
			if let Err(error) = evict(&task_cache, task_hash.as_deref(), &task_id).await {
				tracing::warn!(
					api_key_id = task_id,
					error = %format!("{error:#}"),
					"Follow-up API key credential eviction failed"
				);
			}
		}
	});
	evict(cache, hashed_key, api_key_id).await
}

async fn evict(
	cache: &RedisCache,
	hashed_key: Option<&str>,
	api_key_id: &str,
) -> anyhow::Result<()> {
	// By id first: evicting the hash removes the index, which may point at
	// an older secret than `hashed_key`.
	invalidate_by_api_key_id(cache, api_key_id).await?;
	match hashed_key {
		Some(hashed_key) => invalidate(cache, hashed_key).await,
		None => Ok(()),
	}
}

async fn strict_delete(cache: &RedisCache, key: &str) -> anyhow::Result<()> {
	cache.delete_strict(key).await.with_context(|| {
		// The key holds a hash, not the secret, so it may be logged.
		format!("API key credential cache invalidate failed for key \"{key}\"")
	})
}

/// Writes the credential and its reverse index, then reads both back so a
/// credential never lives without a recoverable id → hash mapping.
async fn write(
	cache: &RedisCache,
	hashed_key: &str,
	entry: &CredentialEntry,
	ttl_seconds: u64,
) -> anyhow::Result<()> {
	let hash_key = api_key_credential_cache_key(hashed_key);
	let id_key = api_key_credential_id_index_key(&entry.api_key_id);
	cache.set(&hash_key, entry, Some(ttl_seconds)).await;
	cache
		.set(
			&id_key,
			&serde_json::json!({ "hashedKey": hashed_key }),
			Some(ttl_seconds),
		)
		.await;

	let primary: Option<CredentialEntry> = cache.get(&hash_key).await;
	let reverse = parse_reverse_entry(cache.get(&id_key).await);
	let confirmed = primary.is_some_and(|p| p.api_key_id == entry.api_key_id)
		&& reverse.as_deref() == Some(hashed_key);
	if !confirmed {
		cache.delete(&hash_key).await;
		cache.delete(&id_key).await;
		anyhow::bail!("API key credential cache write not confirmed for key \"{hash_key}\"");
	}
	Ok(())
}

fn bump_request_stats(db: &PgPool, api_key_id: &str) {
	let db = db.clone();
	let api_key_id = api_key_id.to_string();
	tokio::spawn(async move {
		let result = sqlx::query(
			"UPDATE apikey SET request_count = request_count + 1, last_request = $2 WHERE id = $1",
		)
		.bind(&api_key_id)
		.bind(Utc::now().naive_utc())
		.execute(&db)
		.await;
		if let Err(error) = result {
			tracing::error!(error = %error, "Failed to update API key stats");
		}
	});
}

type ApiKeyRow = (
	String,
	Option<String>,
	Option<String>,
	Option<NaiveDateTime>,
);

pub async fn validate_api_key(
	api_key: &str,
	cache: &RedisCache,
	db: &PgPool,
) -> Option<ApiKeyValidation> {
	if !is_plausible_api_key_shape(api_key) {
		return None;
	}

	let hashed_key = sha256_hex(api_key);
	let now = now_ms();

	let cached: Option<CredentialEntry> =
		cache.get(&api_key_credential_cache_key(&hashed_key)).await;
	if let Some(cached) = cached {
		if is_expired(cached.expires_at_ms, now) || is_user_banned(db, &cached.user_id).await {
			if let Err(error) = invalidate(cache, &hashed_key).await {
				tracing::error!(error = %error, "Failed to invalidate API key credential cache");
			}
			return None;
		}
		bump_request_stats(db, &cached.api_key_id);
		return Some(cached.into());
	}

	let row: Option<ApiKeyRow> = sqlx::query_as(
		"SELECT id, user_id, organization_id, expires_at FROM apikey \
		 WHERE key = $1 AND enabled = true AND deleted_at IS NULL LIMIT 1",
	)
	.bind(&hashed_key)
	.fetch_optional(db)
	.await
	.inspect_err(|error| tracing::error!(error = %error, "API key lookup failed"))
	.ok()
	.flatten();

	// A key without an owner org cannot authenticate (fail closed).
	let (id, Some(user_id), Some(organization_id), expires_at) = row? else {
		return None;
	};
	let entry = CredentialEntry {
		user_id,
		organization_id,
		api_key_id: id,
		expires_at_ms: expires_at.map(|at| at.and_utc().timestamp_millis()),
	};
	if is_expired(entry.expires_at_ms, now) || is_user_banned(db, &entry.user_id).await {
		return None;
	}

	// Cap the TTL by time-to-expiry so expired keys never outlive the secret.
	let ttl = match entry.expires_at_ms {
		Some(ms) => {
			let remaining = (ms - now) / 1000;
			if remaining <= 0 {
				return None;
			}
			API_KEY_CREDENTIAL_CACHE_TTL_SECONDS.min(remaining as u64)
		}
		None => API_KEY_CREDENTIAL_CACHE_TTL_SECONDS,
	};
	if !cache_credential(cache, db, &hashed_key, &entry, ttl).await {
		return None;
	}
	bump_request_stats(db, &entry.api_key_id);
	Some(entry.into())
}

/// Caches a credential read from the database, then reads the row again.
/// A revoke that committed after the first read but evicted before this
/// write would otherwise leave the old secret cached: if the row is no
/// longer live with this hash, the entry is evicted and `false` returned.
///
/// The cache only accelerates: when it cannot be written, or the re-check
/// fails, auth honors the first read and the entry is left out.
async fn cache_credential(
	cache: &RedisCache,
	db: impl PgExecutor<'_>,
	hashed_key: &str,
	entry: &CredentialEntry,
	ttl_seconds: u64,
) -> bool {
	if let Err(error) = write(cache, hashed_key, entry, ttl_seconds).await {
		tracing::error!(error = %error, "Failed to cache API key credential");
		return true;
	}
	let live = sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM apikey WHERE id = $1 AND key = $2 \
		 AND enabled = true AND deleted_at IS NULL)",
	)
	.bind(&entry.api_key_id)
	.bind(hashed_key)
	.fetch_one(db)
	.await;
	if let Ok(true) = live {
		return true;
	}
	if let Err(error) = &live {
		tracing::error!(error = %error, "API key re-check failed; not caching it");
	}
	if let Err(error) = invalidate(cache, hashed_key).await {
		tracing::error!(error = %error, "Failed to invalidate API key credential cache");
	}
	live.is_err()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reads_legacy_and_current_cache_entries() {
		let legacy: CredentialEntry =
			serde_json::from_str(r#"{"userId":"u","organizationId":"o","apiKeyId":"k"}"#).unwrap();
		assert_eq!(legacy.expires_at_ms, None);
		let current: CredentialEntry = serde_json::from_str(
			r#"{"userId":"u","organizationId":"o","apiKeyId":"k","expiresAtMs":1765000000000}"#,
		)
		.unwrap();
		assert_eq!(current.expires_at_ms, Some(1_765_000_000_000));
	}

	#[test]
	fn reverse_entry_formats() {
		assert_eq!(
			parse_reverse_entry(Some(Value::String("h".into()))),
			Some("h".into())
		);
		assert_eq!(
			parse_reverse_entry(Some(serde_json::json!({"hashedKey": "h"}))),
			Some("h".into())
		);
		assert_eq!(parse_reverse_entry(None), None);
	}

	#[test]
	fn expiry() {
		assert!(!is_expired(None, 10));
		assert!(is_expired(Some(10), 10));
		assert!(!is_expired(Some(11), 10));
	}

	#[test]
	fn generated_keys_match_the_ts_format() {
		let key = generate_api_key();
		assert_eq!(key.len(), 35);
		assert!(key.starts_with("rl_prod_"));
		assert!(
			key.bytes()
				.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
		);
		assert!(is_plausible_api_key_shape(&key));
		assert_ne!(key, generate_api_key());
		assert_eq!(key_start(&key), &key[..17]);
		assert_eq!(key_start("short"), "short");
		// sha256("abc"), as `hashApiKey` computes it.
		assert_eq!(
			hash_api_key("abc"),
			"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
		);
	}

	async fn test_cache() -> Option<RedisCache> {
		let redis = crate::cache::Redis::open("redis://:reloop123@localhost:6379").ok()?;
		if redis.ping().await.is_err() {
			eprintln!("skipping: Redis not reachable");
			return None;
		}
		let prefix = format!(
			"reloop-service-test-{}",
			hex::encode(rand::random::<[u8; 8]>())
		);
		Some(redis.cache(&prefix, 60))
	}

	async fn seed(cache: &RedisCache, hashed: &str, api_key_id: &str) {
		let entry = CredentialEntry {
			user_id: "u".into(),
			organization_id: "o".into(),
			api_key_id: api_key_id.into(),
			expires_at_ms: None,
		};
		write(cache, hashed, &entry, 60).await.unwrap();
	}

	async fn exists(cache: &RedisCache, key: &str) -> bool {
		cache.get_strict::<Value>(key).await.unwrap().is_some()
	}

	#[tokio::test]
	async fn invalidates_by_hash_and_by_id() {
		let Some(cache) = test_cache().await else {
			return;
		};
		let (hash_a, hash_b) = (hash_api_key("rl_prod_a"), hash_api_key("rl_prod_b"));

		seed(&cache, &hash_a, "key_a").await;
		invalidate(&cache, &hash_a).await.unwrap();
		assert!(!exists(&cache, &api_key_credential_cache_key(&hash_a)).await);
		assert!(!exists(&cache, &api_key_credential_id_index_key("key_a")).await);

		seed(&cache, &hash_b, "key_b").await;
		invalidate_by_api_key_id(&cache, "key_b").await.unwrap();
		assert!(!exists(&cache, &api_key_credential_cache_key(&hash_b)).await);
		assert!(!exists(&cache, &api_key_credential_id_index_key("key_b")).await);

		// A legacy bare-string index without its primary entry is still removed.
		let index = api_key_credential_id_index_key("key_c");
		cache.set_strict(&index, &"deadbeef", None).await.unwrap();
		invalidate_by_api_key_id(&cache, "key_c").await.unwrap();
		assert!(!exists(&cache, &index).await);

		// Nothing cached is not an error.
		invalidate_by_api_key_id(&cache, "key_missing")
			.await
			.unwrap();
		invalidate(&cache, &hash_a).await.unwrap();
	}

	/// A validator that read the row before the revoke committed writes the
	/// old secret back after the first eviction; the follow-ups remove it.
	#[tokio::test]
	async fn revoke_evicts_a_stale_write_again_later() {
		let Some(cache) = test_cache().await else {
			return;
		};
		static FOLLOW_UPS: [Duration; 2] = [Duration::from_millis(200), Duration::from_millis(600)];
		let (old, rotated) = (hash_api_key("rl_prod_old"), hash_api_key("rl_prod_rotated"));
		seed(&cache, &old, "key_r").await;
		seed(&cache, &rotated, "key_older").await;
		// The index points at an older secret than the one being revoked.
		cache
			.set_strict(
				&api_key_credential_id_index_key("key_r"),
				&serde_json::json!({ "hashedKey": rotated }),
				Some(60),
			)
			.await
			.unwrap();

		revoke_with_follow_ups(&cache, Some(&old), "key_r", &FOLLOW_UPS)
			.await
			.unwrap();
		assert!(!exists(&cache, &api_key_credential_cache_key(&old)).await);
		assert!(!exists(&cache, &api_key_credential_cache_key(&rotated)).await);
		assert!(!exists(&cache, &api_key_credential_id_index_key("key_r")).await);

		// The racing validator's write lands after the eviction...
		seed(&cache, &old, "key_r").await;
		tokio::time::sleep(Duration::from_millis(400)).await;
		// ...and is gone after the first follow-up.
		assert!(!exists(&cache, &api_key_credential_cache_key(&old)).await);
		assert!(!exists(&cache, &api_key_credential_id_index_key("key_r")).await);

		// A later stale write is caught by the second one.
		seed(&cache, &old, "key_r").await;
		tokio::time::sleep(Duration::from_millis(400)).await;
		assert!(!exists(&cache, &api_key_credential_cache_key(&old)).await);
	}

	/// A key revoked between the database read and the cache write is not
	/// left in the cache, and does not authenticate.
	#[tokio::test]
	async fn caching_rechecks_that_the_key_is_still_live() {
		let Some(cache) = test_cache().await else {
			return;
		};
		let Ok(db) = PgPool::connect("postgres://reloop:reloop123@localhost:5432/reloop").await
		else {
			eprintln!("skipping: Postgres not reachable");
			return;
		};
		// Everything happens in a transaction that is rolled back on drop.
		let mut tx = db.begin().await.unwrap();
		let suffix = hex::encode(rand::random::<[u8; 8]>());
		let (org, user, id) = (
			format!("org_svc_test_{suffix}"),
			format!("user_svc_test_{suffix}"),
			format!("api_key_svc_test_{suffix}"),
		);
		let hashed = hash_api_key(&format!("rl_prod_{suffix}"));
		for (statement, value) in [
			(
				"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 't', $1, now())",
				&org,
			),
			(
				"INSERT INTO \"user\" (id, name, email) VALUES ($1, 't', $1 || '@example.test')",
				&user,
			),
		] {
			sqlx::query(statement)
				.bind(value)
				.execute(&mut *tx)
				.await
				.unwrap();
		}
		sqlx::query(
			"INSERT INTO apikey (id, key, organization_id, user_id, enabled, created_at, updated_at) \
			 VALUES ($1, $2, $3, $4, false, now(), now())",
		)
		.bind(&id)
		.bind(&hashed)
		.bind(&org)
		.bind(&user)
		.execute(&mut *tx)
		.await
		.unwrap();
		let entry = CredentialEntry {
			user_id: user,
			organization_id: org,
			api_key_id: id.clone(),
			expires_at_ms: None,
		};

		// Disabled after the first read: not cached.
		assert!(!cache_credential(&cache, &mut *tx, &hashed, &entry, 60).await);
		assert!(!exists(&cache, &api_key_credential_cache_key(&hashed)).await);

		sqlx::query("UPDATE apikey SET enabled = true WHERE id = $1")
			.bind(&id)
			.execute(&mut *tx)
			.await
			.unwrap();
		assert!(cache_credential(&cache, &mut *tx, &hashed, &entry, 60).await);
		assert!(exists(&cache, &api_key_credential_cache_key(&hashed)).await);

		// Rotated after the first read: the old hash is not cached.
		sqlx::query("UPDATE apikey SET key = 'other' WHERE id = $1")
			.bind(&id)
			.execute(&mut *tx)
			.await
			.unwrap();
		assert!(!cache_credential(&cache, &mut *tx, &hashed, &entry, 60).await);
		assert!(!exists(&cache, &api_key_credential_cache_key(&hashed)).await);
		assert!(!exists(&cache, &api_key_credential_id_index_key(&id)).await);
	}
}
