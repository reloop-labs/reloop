//! Emailed-export job records and single-flight locks in Redis, shared with
//! the TS service: `audience:export:email:record:<id>` (JSON, 7 days) and
//! `audience:export:{contacts,email}:<org>` locks taken with `SET NX EX`.

use reloop_service::cache::{Redis, RedisCache};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// The TS service's `RedisCache("audience")`.
pub const CACHE_PREFIX: &str = "audience";
/// Kept for 7 days, matching the emailed link.
pub const RECORD_TTL_SECONDS: u64 = 7 * 24 * 60 * 60;
/// Seconds clients should wait between status polls.
pub const POLL_INTERVAL_SECONDS: u64 = 5;
/// How long an emailed export may hold its organization's lock.
pub const EMAIL_LOCK_TTL_SECONDS: u64 = 1800;

pub fn cache(redis: &Redis) -> RedisCache {
	redis.cache(CACHE_PREFIX, RECORD_TTL_SECONDS)
}

pub fn stream_lock_key(organization_id: &str) -> String {
	format!("export:contacts:{organization_id}")
}

pub fn email_lock_key(organization_id: &str) -> String {
	format!("export:email:{organization_id}")
}

fn record_key(export_id: &str) -> String {
	format!("export:email:record:{export_id}")
}

/// Public path of an export's status resource.
pub fn status_path(export_id: &str) -> String {
	format!("/api/contacts/v1/exports/{export_id}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
	Queued,
	Processing,
	Ready,
	Failed,
}

impl JobStatus {
	pub fn is_running(self) -> bool {
		matches!(self, Self::Queued | Self::Processing)
	}
}

/// `ExportJobRecord`, fields in the TS order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRecord {
	pub organization_id: String,
	pub status: JobStatus,
	pub total_rows: i64,
	pub recipient: String,
	pub created_at: String,
	#[serde(skip_serializing_if = "Option::is_none", default)]
	pub completed_at: Option<String>,
}

pub async fn read(cache: &RedisCache, export_id: &str) -> anyhow::Result<Option<JobRecord>> {
	cache.get_strict(&record_key(export_id)).await
}

pub async fn write(cache: &RedisCache, export_id: &str, record: &JobRecord) -> anyhow::Result<()> {
	cache
		.set_strict(&record_key(export_id), record, Some(RECORD_TTL_SECONDS))
		.await
}

/// Moves a job to `status`, keeping its other fields. Best effort: the
/// outcome is still emailed; a stale status only affects polling.
pub async fn update(
	cache: &RedisCache,
	export_id: &str,
	status: JobStatus,
	total_rows: Option<i64>,
	completed_at: Option<String>,
) {
	let result = async {
		let Some(mut record) = read(cache, export_id).await? else {
			return Ok(());
		};
		record.status = status;
		if let Some(total) = total_rows {
			record.total_rows = total;
		}
		if completed_at.is_some() {
			record.completed_at = completed_at;
		}
		write(cache, export_id, &record).await
	}
	.await;
	if let Err(error) = result {
		tracing::warn!(export_id, error = %format!("{error:#}"), "export record update failed");
	}
}

/// `acquireExportLock`: `SET NX EX` with `Date.now()` as the value. Fails
/// open when Redis is down (the route limit still bounds exports).
pub async fn acquire_lock(cache: &RedisCache, key: &str, ttl_seconds: u64) -> bool {
	match cache
		.set_if_absent_strict(key, &chrono::Utc::now().timestamp_millis(), ttl_seconds)
		.await
	{
		Ok(acquired) => acquired,
		Err(error) => {
			tracing::warn!(error = %format!("{error:#}"), "export lock unavailable; failing open");
			true
		}
	}
}

/// Whether the lock is currently held; `None` when Redis cannot say.
pub async fn lock_held(cache: &RedisCache, key: &str) -> Option<bool> {
	cache.get_raw(key).await.ok().map(|v| v.is_some())
}

/// Released on drop (client disconnect, panic, early return) as well as
/// explicitly. The TTL is the backstop if even that fails.
pub struct LockGuard {
	cache: Option<RedisCache>,
	key: String,
}

impl LockGuard {
	pub fn new(cache: RedisCache, key: String) -> Self {
		Self {
			cache: Some(cache),
			key,
		}
	}

	pub async fn release(mut self) {
		if let Some(cache) = self.cache.take() {
			cache.delete(&self.key).await;
		}
	}
}

impl Drop for LockGuard {
	fn drop(&mut self) {
		if let Some(cache) = self.cache.take() {
			let key = std::mem::take(&mut self.key);
			if let Ok(handle) = tokio::runtime::Handle::try_current() {
				handle.spawn(async move { cache.delete(&key).await });
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn record_json_matches_the_typescript() {
		let record = JobRecord {
			organization_id: "org_1".into(),
			status: JobStatus::Queued,
			total_rows: 3,
			recipient: "a@b.c".into(),
			created_at: "2026-01-01T00:00:00.000Z".into(),
			completed_at: None,
		};
		let json = serde_json::to_string(&record).unwrap();
		assert_eq!(
			json,
			r#"{"organizationId":"org_1","status":"queued","totalRows":3,"recipient":"a@b.c","createdAt":"2026-01-01T00:00:00.000Z"}"#
		);
		// A TS record with completedAt round-trips.
		let ts = r#"{"organizationId":"o","status":"ready","totalRows":1,"recipient":"r","createdAt":"c","completedAt":"d"}"#;
		let parsed: JobRecord = serde_json::from_str(ts).unwrap();
		assert_eq!(parsed.completed_at.as_deref(), Some("d"));
		assert_eq!(serde_json::to_string(&parsed).unwrap(), ts);
	}

	#[test]
	fn keys_match_the_typescript() {
		assert_eq!(stream_lock_key("o"), "export:contacts:o");
		assert_eq!(email_lock_key("o"), "export:email:o");
		assert_eq!(record_key("exp_1"), "export:email:record:exp_1");
		assert_eq!(status_path("exp_1"), "/api/contacts/v1/exports/exp_1");
	}
}
