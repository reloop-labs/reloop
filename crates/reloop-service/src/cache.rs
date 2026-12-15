//! Redis access compatible with `@reloop/cache/redis-client` (`RedisCache`).
//!
//! Values are JSON, except plain strings which are stored raw. Keys are
//! `<prefix>:<key>`, so Rust and Bun services read each other's entries.

use std::sync::Arc;

use redis::{
	AsyncCommands,
	aio::{ConnectionManager, ConnectionManagerConfig},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::sync::OnceCell;

const REDIS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// One lazily opened, auto-reconnecting connection shared by every cache in a
/// service. The service boots even when Redis is down.
#[derive(Clone)]
pub struct Redis {
	client: redis::Client,
	conn: Arc<OnceCell<ConnectionManager>>,
}

impl Redis {
	pub fn open(url: &str) -> anyhow::Result<Self> {
		Ok(Self {
			client: redis::Client::open(url)?,
			conn: Arc::new(OnceCell::new()),
		})
	}

	/// Connects on first use. Connecting and every command are time-limited so
	/// a Redis outage fails requests fast instead of hanging them.
	pub async fn conn(&self) -> redis::RedisResult<ConnectionManager> {
		self.conn
			.get_or_try_init(|| async {
				let config = ConnectionManagerConfig::new()
					.set_connection_timeout(REDIS_TIMEOUT)
					.set_response_timeout(REDIS_TIMEOUT)
					.set_number_of_retries(1);
				tokio::time::timeout(
					REDIS_TIMEOUT * 2,
					ConnectionManager::new_with_config(self.client.clone(), config),
				)
				.await
				.map_err(|_| {
					redis::RedisError::from((redis::ErrorKind::IoError, "Redis connect timed out"))
				})?
			})
			.await
			.cloned()
	}

	pub async fn ping(&self) -> anyhow::Result<()> {
		let mut conn = self.conn().await?;
		let _: String = redis::cmd("PING").query_async(&mut conn).await?;
		Ok(())
	}

	/// INCR on a raw (unprefixed) key.
	pub async fn incr(&self, raw_key: &str) -> redis::RedisResult<i64> {
		self.conn().await?.incr(raw_key, 1).await
	}

	/// INCRBY on a raw (unprefixed) key (`RedisCache.incrementBy`).
	pub async fn incr_by(&self, raw_key: &str, amount: i64) -> redis::RedisResult<i64> {
		self.conn().await?.incr(raw_key, amount).await
	}

	/// EXPIRE on a raw (unprefixed) key.
	pub async fn expire(&self, raw_key: &str, seconds: i64) -> redis::RedisResult<bool> {
		self.conn().await?.expire(raw_key, seconds).await
	}

	/// GET of an integer on a raw (unprefixed) key.
	pub async fn get_i64(&self, raw_key: &str) -> redis::RedisResult<Option<i64>> {
		self.conn().await?.get(raw_key).await
	}

	/// TTL on a raw (unprefixed) key: -1 without expiry, -2 when missing.
	pub async fn ttl(&self, raw_key: &str) -> redis::RedisResult<i64> {
		self.conn().await?.ttl(raw_key).await
	}

	pub fn cache(&self, prefix: &str, default_ttl: u64) -> RedisCache {
		RedisCache {
			redis: self.clone(),
			prefix: Arc::from(prefix),
			default_ttl,
		}
	}
}

/// A prefixed key/value view over [`Redis`], matching `RedisCache`.
///
/// The plain methods are best-effort (errors are logged and swallowed) like
/// their TypeScript counterparts; `*_strict` methods return errors for
/// fail-closed paths.
#[derive(Clone)]
pub struct RedisCache {
	redis: Redis,
	prefix: Arc<str>,
	default_ttl: u64,
}

fn encode(value: &impl Serialize) -> serde_json::Result<String> {
	match serde_json::to_value(value)? {
		Value::String(raw) => Ok(raw),
		other => serde_json::to_string(&other),
	}
}

fn decode<T: DeserializeOwned>(raw: String) -> Option<T> {
	match serde_json::from_str(&raw) {
		Ok(value) => Some(value),
		// Non-JSON values were stored as raw strings.
		Err(_) => serde_json::from_value(Value::String(raw)).ok(),
	}
}

/// Keys can hold secrets (`session:token:<token>`), so logs carry the key's
/// first segment and a short hash instead.
fn redacted(key: &str) -> String {
	let kind = key.split(':').next().unwrap_or_default();
	let hash = crate::auth::keys::sha256_hex(key);
	format!("{kind}:#{}", &hash[..12])
}

impl RedisCache {
	fn key(&self, key: &str) -> String {
		format!("{}:{key}", self.prefix)
	}

	pub async fn get_strict<T: DeserializeOwned>(&self, key: &str) -> anyhow::Result<Option<T>> {
		let raw: Option<String> = self.redis.conn().await?.get(self.key(key)).await?;
		Ok(raw.and_then(decode))
	}

	pub async fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
		match self.get_strict(key).await {
			Ok(value) => value,
			Err(error) => {
				tracing::error!(prefix = %self.prefix, key = %redacted(key), error = %error, "Redis get error");
				None
			}
		}
	}

	pub async fn set_strict(
		&self,
		key: &str,
		value: &impl Serialize,
		ttl_seconds: Option<u64>,
	) -> anyhow::Result<()> {
		let encoded = encode(value)?;
		let ttl = ttl_seconds.unwrap_or(self.default_ttl);
		let mut conn = self.redis.conn().await?;
		if ttl > 0 {
			let _: () = conn.set_ex(self.key(key), encoded, ttl).await?;
		} else {
			let _: () = conn.set(self.key(key), encoded).await?;
		}
		Ok(())
	}

	pub async fn set(&self, key: &str, value: &impl Serialize, ttl_seconds: Option<u64>) {
		if let Err(error) = self.set_strict(key, value, ttl_seconds).await {
			tracing::error!(prefix = %self.prefix, key = %redacted(key), error = %error, "Redis set error");
		}
	}

	/// `setIfAbsent`: `SET NX EX`, returning whether this call created the
	/// key. Errors are returned so the caller picks fail open or closed.
	pub async fn set_if_absent_strict(
		&self,
		key: &str,
		value: &impl Serialize,
		ttl_seconds: u64,
	) -> anyhow::Result<bool> {
		let encoded = encode(value)?;
		let mut conn = self.redis.conn().await?;
		let created: Option<String> = redis::cmd("SET")
			.arg(self.key(key))
			.arg(encoded)
			.arg("NX")
			.arg("EX")
			.arg(ttl_seconds.max(1))
			.query_async(&mut conn)
			.await?;
		Ok(created.is_some())
	}

	/// Atomically claims `key` (`SET NX EX` with the raw value `"1"`):
	/// exactly one concurrent caller gets `true`. The value is written as is,
	/// like the TypeScript `setIfAbsent(key, "1", ttl)`.
	pub async fn claim(&self, key: &str, ttl_seconds: u64) -> anyhow::Result<bool> {
		self.claim_with(key, "1", ttl_seconds).await
	}

	/// [`RedisCache::claim`] storing `value`. Strings are written raw by
	/// [`RedisCache::set_if_absent_strict`], so this is byte-compatible
	/// with the TypeScript writer.
	pub async fn claim_with(
		&self,
		key: &str,
		value: &str,
		ttl_seconds: u64,
	) -> anyhow::Result<bool> {
		self.set_if_absent_strict(key, &value, ttl_seconds).await
	}

	/// The stored string exactly as written (no JSON decoding, so `"012345"`
	/// stays `"012345"`).
	pub async fn get_raw(&self, key: &str) -> anyhow::Result<Option<String>> {
		Ok(self.redis.conn().await?.get(self.key(key)).await?)
	}

	/// Writes `value` as is, with `ttl_seconds` (0 = no expiry).
	pub async fn set_raw(&self, key: &str, value: &str, ttl_seconds: u64) -> anyhow::Result<()> {
		let mut conn = self.redis.conn().await?;
		if ttl_seconds > 0 {
			let _: () = conn.set_ex(self.key(key), value, ttl_seconds).await?;
		} else {
			let _: () = conn.set(self.key(key), value).await?;
		}
		Ok(())
	}

	/// `incrementWithTtl`: INCR, setting the expiry when the counter is new.
	pub async fn increment_with_ttl(&self, key: &str, ttl_seconds: u64) -> anyhow::Result<i64> {
		let key = self.key(key);
		let mut conn = self.redis.conn().await?;
		let value: i64 = conn.incr(&key, 1).await?;
		if value == 1 && ttl_seconds > 0 {
			let _: bool = conn.expire(&key, ttl_seconds as i64).await?;
		}
		Ok(value)
	}

	pub async fn delete_strict(&self, key: &str) -> anyhow::Result<()> {
		let _: () = self.redis.conn().await?.del(self.key(key)).await?;
		Ok(())
	}

	pub async fn delete(&self, key: &str) {
		if let Err(error) = self.delete_strict(key).await {
			tracing::error!(prefix = %self.prefix, key = %redacted(key), error = %error, "Redis delete error");
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn strings_are_stored_raw_and_objects_as_json() {
		assert_eq!(encode(&"abc").unwrap(), "abc");
		assert_eq!(encode(&serde_json::json!({"a": 1})).unwrap(), r#"{"a":1}"#);
		assert_eq!(encode(&42).unwrap(), "42");
	}

	#[test]
	fn log_keys_never_contain_the_secret() {
		let logged = redacted("session:token:SECRETTOKEN");
		assert!(logged.starts_with("session:#"));
		assert!(!logged.contains("SECRETTOKEN"));
	}

	#[test]
	fn decode_falls_back_to_raw_string() {
		assert_eq!(decode::<String>("not json".into()), Some("not json".into()));
		assert_eq!(decode::<f64>("1765000000".into()), Some(1_765_000_000.0));
		assert_eq!(
			decode::<Vec<String>>(r#"["a"]"#.into()),
			Some(vec!["a".into()])
		);
	}
}
