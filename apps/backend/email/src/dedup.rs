//! Deduplication and throttling in Redis, wire-compatible with the
//! TypeScript `utils/dedup.ts`: same keys (under `RedisCache("email")`) and
//! the same raw values, so Bun and Rust workers dedup against each other
//! during the cutover.

use futures_util::future::BoxFuture;
use reloop_service::cache::RedisCache;
use sha2::{Digest, Sha256};

/// The Redis operations dedup needs; a trait so tests run in memory.
pub trait DedupStore: Send + Sync {
	fn claim_with<'a>(
		&'a self,
		key: &'a str,
		value: &'a str,
		ttl: u64,
	) -> BoxFuture<'a, anyhow::Result<bool>>;
	fn get_raw<'a>(&'a self, key: &'a str) -> BoxFuture<'a, anyhow::Result<Option<String>>>;
	fn set_raw<'a>(
		&'a self,
		key: &'a str,
		value: &'a str,
		ttl: u64,
	) -> BoxFuture<'a, anyhow::Result<()>>;
	fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, anyhow::Result<()>>;
	fn increment_with_ttl<'a>(
		&'a self,
		key: &'a str,
		ttl: u64,
	) -> BoxFuture<'a, anyhow::Result<i64>>;
}

impl DedupStore for RedisCache {
	fn claim_with<'a>(
		&'a self,
		key: &'a str,
		value: &'a str,
		ttl: u64,
	) -> BoxFuture<'a, anyhow::Result<bool>> {
		Box::pin(RedisCache::claim_with(self, key, value, ttl))
	}
	fn get_raw<'a>(&'a self, key: &'a str) -> BoxFuture<'a, anyhow::Result<Option<String>>> {
		Box::pin(RedisCache::get_raw(self, key))
	}
	fn set_raw<'a>(
		&'a self,
		key: &'a str,
		value: &'a str,
		ttl: u64,
	) -> BoxFuture<'a, anyhow::Result<()>> {
		Box::pin(RedisCache::set_raw(self, key, value, ttl))
	}
	fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, anyhow::Result<()>> {
		Box::pin(self.delete_strict(key))
	}
	fn increment_with_ttl<'a>(
		&'a self,
		key: &'a str,
		ttl: u64,
	) -> BoxFuture<'a, anyhow::Result<i64>> {
		Box::pin(RedisCache::increment_with_ttl(self, key, ttl))
	}
}

/// Keys hold recipient addresses, so logs get a short hash instead.
fn log_key(key: &str) -> String {
	let kind: Vec<&str> = key.splitn(3, ':').take(2).collect();
	format!(
		"{}#{}",
		kind.join(":"),
		&hex::encode(Sha256::digest(key))[..12]
	)
}

/// Atomically claims `key` (SET NX EX): exactly one concurrent caller gets
/// `true`. Fails open: with Redis down we would rather send a duplicate than
/// drop an OTP or invite.
pub async fn claim_once(store: &dyn DedupStore, key: &str, ttl: u64) -> bool {
	claim_value(store, key, "1", ttl).await
}

async fn claim_value(store: &dyn DedupStore, key: &str, value: &str, ttl: u64) -> bool {
	match store.claim_with(key, value, ttl).await {
		Ok(claimed) => claimed,
		Err(error) => {
			tracing::warn!(key = %log_key(key), error = format!("{error:#}"), "Dedup claim failed; sending without dedup");
			true
		}
	}
}

/// Drops a claim after a failed send so a re-publish can go through.
pub async fn release(store: &dyn DedupStore, key: &str) {
	if let Err(error) = store.delete(key).await {
		tracing::warn!(key = %log_key(key), error = format!("{error:#}"), "Dedup release failed");
	}
}

/// Stored instead of the OTP itself, so Redis never holds a live sign-in
/// code. `h:` keeps it a string for the TypeScript reader's `JSON.parse`.
pub fn otp_fingerprint(otp: &str) -> String {
	format!("h:{}", hex::encode(Sha256::digest(otp.as_bytes())))
}

/// One key per (email, type): the same code published twice goes out once,
/// a new code always goes out. SET NX decides the common case atomically;
/// an existing key holds the previous code's fingerprint.
pub async fn claim_otp(store: &dyn DedupStore, key: &str, otp: &str, ttl: u64) -> bool {
	let fingerprint = otp_fingerprint(otp);
	if claim_value(store, key, &fingerprint, ttl).await {
		return true;
	}
	if let Ok(Some(existing)) = store.get_raw(key).await
		&& existing == fingerprint
	{
		return false;
	}
	if let Err(error) = store.set_raw(key, &fingerprint, ttl).await {
		tracing::warn!(key = %log_key(key), error = format!("{error:#}"), "OTP dedup update failed");
	}
	true
}

/// Mails to one recipient per hour.
pub const DNS_CONFIG_MAX_PER_RECIPIENT_HOUR: i64 = 5;
/// The same domain to the same recipient at most once per window.
pub const DNS_CONFIG_REPEAT_WINDOW_SECONDS: u64 = 10 * 60;
/// Mails about one domain per hour, whoever they go to.
pub const DNS_CONFIG_MAX_PER_DOMAIN_HOUR: i64 = 10;
/// Mails one organization may trigger per hour (when the payload names it).
pub const DNS_CONFIG_MAX_PER_ORGANIZATION_HOUR: i64 = 20;

/// `dns_config.requested` carries a recipient the session user typed in;
/// without limits any account could make the platform mail any address in a
/// loop. The repeat window and per-recipient keys are the TypeScript ones;
/// the per-domain and per-organization limits are new. Counters fail closed:
/// this mail is never urgent, and it is the one an attacker controls.
pub async fn allow_dns_config_send(
	store: &dyn DedupStore,
	email: &str,
	domain: &str,
	organization_id: Option<&str>,
) -> bool {
	let recipient = email.trim().to_lowercase();
	let domain = domain.trim().to_lowercase();
	let repeat_key = format!("email:dns-config:{recipient}:{domain}");
	if !claim_once(store, &repeat_key, DNS_CONFIG_REPEAT_WINDOW_SECONDS).await {
		return false;
	}
	let mut limits = vec![
		(
			format!("email:dns-config-rcpt:{recipient}"),
			DNS_CONFIG_MAX_PER_RECIPIENT_HOUR,
		),
		(
			format!("email:dns-config-domain:{domain}"),
			DNS_CONFIG_MAX_PER_DOMAIN_HOUR,
		),
	];
	if let Some(org) = organization_id.map(str::trim).filter(|o| !o.is_empty()) {
		limits.push((
			format!("email:dns-config-org:{org}"),
			DNS_CONFIG_MAX_PER_ORGANIZATION_HOUR,
		));
	}
	for (key, max) in limits {
		match store.increment_with_ttl(&key, 60 * 60).await {
			Ok(count) if count <= max => {}
			Ok(_) => return false,
			Err(error) => {
				tracing::warn!(key = %log_key(&key), error = format!("{error:#}"), "DNS config throttle unavailable; not sending");
				return false;
			}
		}
	}
	true
}

#[cfg(test)]
pub mod memory {
	//! In-memory [`DedupStore`] with real SET NX semantics.

	use std::{collections::HashMap, sync::Mutex};

	use super::*;

	#[derive(Default)]
	pub struct MemoryStore {
		pub data: Mutex<HashMap<String, String>>,
		pub fail: bool,
	}

	impl MemoryStore {
		fn check(&self) -> anyhow::Result<()> {
			anyhow::ensure!(!self.fail, "redis down");
			Ok(())
		}
	}

	impl DedupStore for MemoryStore {
		fn claim_with<'a>(
			&'a self,
			key: &'a str,
			value: &'a str,
			_: u64,
		) -> BoxFuture<'a, anyhow::Result<bool>> {
			Box::pin(async move {
				self.check()?;
				let mut data = self.data.lock().unwrap();
				if data.contains_key(key) {
					return Ok(false);
				}
				data.insert(key.into(), value.into());
				Ok(true)
			})
		}
		fn get_raw<'a>(&'a self, key: &'a str) -> BoxFuture<'a, anyhow::Result<Option<String>>> {
			Box::pin(async move {
				self.check()?;
				Ok(self.data.lock().unwrap().get(key).cloned())
			})
		}
		fn set_raw<'a>(
			&'a self,
			key: &'a str,
			value: &'a str,
			_: u64,
		) -> BoxFuture<'a, anyhow::Result<()>> {
			Box::pin(async move {
				self.check()?;
				self.data.lock().unwrap().insert(key.into(), value.into());
				Ok(())
			})
		}
		fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, anyhow::Result<()>> {
			Box::pin(async move {
				self.check()?;
				self.data.lock().unwrap().remove(key);
				Ok(())
			})
		}
		fn increment_with_ttl<'a>(
			&'a self,
			key: &'a str,
			_: u64,
		) -> BoxFuture<'a, anyhow::Result<i64>> {
			Box::pin(async move {
				self.check()?;
				let mut data = self.data.lock().unwrap();
				let next = data
					.get(key)
					.and_then(|v| v.parse::<i64>().ok())
					.unwrap_or(0)
					+ 1;
				data.insert(key.into(), next.to_string());
				Ok(next)
			})
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{memory::MemoryStore, *};

	#[tokio::test]
	async fn concurrent_duplicates_exactly_one_claim_wins() {
		let store = MemoryStore::default();
		let claims = (0..10).map(|_| claim_once(&store, "email:welcome:a@b.c", 60));
		let results = futures_util::future::join_all(claims).await;
		assert_eq!(results.iter().filter(|&&c| c).count(), 1);
		assert_eq!(store.data.lock().unwrap()["email:welcome:a@b.c"], "1");
	}

	#[tokio::test]
	async fn fails_open_when_redis_errors() {
		let store = MemoryStore {
			fail: true,
			..Default::default()
		};
		assert!(claim_once(&store, "k", 60).await);
		assert!(claim_otp(&store, "k", "123456", 60).await);
		// …but the abuse throttle fails closed.
		assert!(!allow_dns_config_send(&store, "v@x.com", "a.com", None).await);
	}

	#[tokio::test]
	async fn otp_same_code_once_new_code_always_never_stored_in_clear() {
		let store = MemoryStore::default();
		let key = "email:otp:a@b.c:sign-in";
		let first = futures_util::future::join_all([
			claim_otp(&store, key, "012345", 60),
			claim_otp(&store, key, "012345", 60),
		])
		.await;
		assert_eq!(first.iter().filter(|&&c| c).count(), 1);
		assert!(claim_otp(&store, key, "999999", 60).await);
		assert!(!claim_otp(&store, key, "999999", 60).await);
		let stored = store.data.lock().unwrap()[key].clone();
		assert!(!stored.contains("999999"));
		// Byte-identical to the TypeScript `otpFingerprint`.
		assert_eq!(
			stored,
			format!("h:{}", hex::encode(Sha256::digest(b"999999")))
		);
		// Leading zeros are part of the code.
		assert_ne!(otp_fingerprint("012345"), otp_fingerprint("12345"));
	}

	#[tokio::test]
	async fn dns_config_mail_is_throttled_per_recipient_and_domain() {
		let store = MemoryStore::default();
		assert!(allow_dns_config_send(&store, "v@x.com", "a.com", None).await);
		assert!(!allow_dns_config_send(&store, "V@x.com", "A.com", None).await);
		let mut allowed = 1;
		for i in 0..20 {
			if allow_dns_config_send(&store, "v@x.com", &format!("d{i}.com"), None).await {
				allowed += 1;
			}
		}
		assert_eq!(allowed, DNS_CONFIG_MAX_PER_RECIPIENT_HOUR);

		let mut to_one_domain = 0;
		for i in 0..30 {
			if allow_dns_config_send(&store, &format!("r{i}@y.com"), "victim.com", None).await {
				to_one_domain += 1;
			}
		}
		assert_eq!(to_one_domain, DNS_CONFIG_MAX_PER_DOMAIN_HOUR);

		let mut per_org = 0;
		for i in 0..40 {
			if allow_dns_config_send(
				&store,
				&format!("o{i}@z.com"),
				&format!("o{i}.com"),
				Some("org_1"),
			)
			.await
			{
				per_org += 1;
			}
		}
		assert_eq!(per_org, DNS_CONFIG_MAX_PER_ORGANIZATION_HOUR);
	}

	#[test]
	fn log_keys_hide_the_address() {
		let logged = log_key("email:otp:alice@example.com:sign-in");
		assert!(logged.starts_with("email:otp#"));
		assert!(!logged.contains("alice"));
	}
}
