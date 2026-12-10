//! API key validation, a port of `@reloop/auth/apikey/validate` and its
//! credential cache. Cache entries are keyed by the hashed secret and shared
//! with the Bun services, so revocation there evicts here too.

use chrono::{NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;

use super::keys::{
	api_key_credential_cache_key, api_key_credential_id_index_key, is_plausible_api_key_shape,
	sha256_hex,
};
use super::user::is_user_banned;
use crate::cache::RedisCache;

pub const API_KEY_CREDENTIAL_CACHE_TTL_SECONDS: u64 = 30 * 24 * 60 * 60;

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

async fn invalidate(cache: &RedisCache, hashed_key: &str) -> anyhow::Result<()> {
	let key = api_key_credential_cache_key(hashed_key);
	let entry: Option<CredentialEntry> = cache.get(&key).await;
	cache.delete_strict(&key).await?;
	if let Some(entry) = entry {
		cache
			.delete_strict(&api_key_credential_id_index_key(&entry.api_key_id))
			.await?;
	}
	Ok(())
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
	// The cache only accelerates; auth honors the database on write failure.
	if let Err(error) = write(cache, &hashed_key, &entry, ttl).await {
		tracing::error!(error = %error, "Failed to cache API key credential");
	}

	bump_request_stats(db, &entry.api_key_id);
	Some(entry.into())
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
}
