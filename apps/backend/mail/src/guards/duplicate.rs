//! `lib/duplicate-guard.ts`: burst protection for the "same sender → same
//! recipient + same content, twice in a row" spam pattern.
//!
//! Two layers, both Redis-backed and fail-open (a cache outage must never
//! block legitimate mail, as in the rate limiter):
//!
//!  1. Exact fingerprint: sha256(org + from + normalized recipients +
//!     subject + content hash). Content covers html/text, template id +
//!     variables, attachments, thread and schedule. Second identical send
//!     within 10 min → 429 (`dup:send:org:<org>:fp:<sha256>`). Skipped when
//!     the caller supplies an Idempotency-Key, and released if the send
//!     fails before KumoMTA accepts it.
//!  2. Recipient velocity: >3 sends to the same bare address from the same
//!     org within 60 s → 429 (`dup:send:org:<org>:rcpt:<sha256>`).

use reloop_service::{ApiError, cache::Redis};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{bare_email, js_to_array};
use crate::models::{AttachmentInput, OneOrMany, TemplateRef};

pub const DUPLICATE_FINGERPRINT_TTL_SECONDS: i64 = 600;
pub const RECIPIENT_VELOCITY_WINDOW_SECONDS: i64 = 60;
pub const RECIPIENT_VELOCITY_MAX: i64 = 3;

/// `DuplicateGuardRedis` (raw keys), so tests can use an in-memory fake.
pub trait DuplicateGuardRedis: Sync {
	fn increment(&self, raw_key: &str) -> impl Future<Output = anyhow::Result<i64>> + Send;
	fn expire(
		&self,
		raw_key: &str,
		seconds: i64,
	) -> impl Future<Output = anyhow::Result<()>> + Send;
}

impl DuplicateGuardRedis for Redis {
	async fn increment(&self, raw_key: &str) -> anyhow::Result<i64> {
		Ok(self.incr(raw_key).await?)
	}

	async fn expire(&self, raw_key: &str, seconds: i64) -> anyhow::Result<()> {
		Redis::expire(self, raw_key, seconds).await?;
		Ok(())
	}
}

/// `DuplicateFingerprintInput & { idempotencyKey }`.
pub struct DuplicateInput<'a> {
	pub organization_id: &'a str,
	pub from: &'a str,
	pub to: Option<&'a OneOrMany>,
	pub cc: Option<&'a OneOrMany>,
	pub bcc: Option<&'a OneOrMany>,
	pub subject: &'a str,
	pub html: Option<&'a str>,
	pub text: Option<&'a str>,
	pub template: Option<&'a TemplateRef>,
	pub attachments: Option<&'a [AttachmentInput]>,
	pub thread_id: Option<&'a str>,
	pub scheduled_at: Option<&'a str>,
	pub idempotency_key: Option<&'a str>,
}

/// `toList`: bare, lowercased, non-empty, sorted (JS default sort: UTF-16
/// code unit order).
fn to_list(value: Option<&OneOrMany>) -> Vec<String> {
	let mut list: Vec<String> = js_to_array(value)
		.iter()
		.map(|s| bare_email(s))
		.filter(|s| !s.is_empty())
		.collect();
	list.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
	list
}

fn sha256(input: &str) -> String {
	hex::encode(Sha256::digest(input.as_bytes()))
}

/// `JSON.stringify` of a string.
fn json_string(s: &str) -> String {
	serde_json::to_string(s).unwrap_or_default()
}

/// `stableStringify`: JSON with sorted object keys (UTF-16 order) so
/// `{a,b}` and `{b,a}` hash the same. Numbers print as JS does.
fn stable_stringify(value: &Value) -> String {
	match value {
		Value::Null => "null".to_string(),
		Value::Bool(_) | Value::Number(_) => reloop_send::template_vars::js_string(value),
		Value::String(s) => json_string(s),
		Value::Array(items) => format!(
			"[{}]",
			items
				.iter()
				.map(stable_stringify)
				.collect::<Vec<_>>()
				.join(",")
		),
		Value::Object(map) => {
			let mut keys: Vec<&String> = map.keys().collect();
			keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
			format!(
				"{{{}}}",
				keys.iter()
					.map(|k| format!("{}:{}", json_string(k), stable_stringify(&map[k.as_str()])))
					.collect::<Vec<_>>()
					.join(",")
			)
		}
	}
}

/// `buildDuplicateFingerprint`: deterministic fingerprint for an outbound
/// send.
pub fn build_duplicate_fingerprint(input: &DuplicateInput<'_>) -> String {
	let recipients = [to_list(input.to), to_list(input.cc), to_list(input.bcc)]
		.concat()
		.join(",");
	let attachment_key: Vec<Value> = input
		.attachments
		.unwrap_or_default()
		.iter()
		.map(|a| {
			let content = match &a.content {
				None | Some(Value::Null) => String::new(),
				Some(Value::String(s)) => sha256(s),
				Some(other) => sha256(&stable_stringify(other)),
			};
			serde_json::json!({
				"filename": a.filename.clone().unwrap_or_default(),
				"path": a.path.clone().unwrap_or_default(),
				"content": content,
				"cid": a.content_id.clone().unwrap_or_default(),
			})
		})
		.collect();
	let template = input
		.template
		.and_then(|t| serde_json::to_value(t).ok())
		.unwrap_or(Value::Null);
	let body_hash = sha256(
		&[
			input.html.unwrap_or("").to_string(),
			input.text.unwrap_or("").to_string(),
			stable_stringify(&template),
			stable_stringify(&Value::Array(attachment_key)),
			input.thread_id.unwrap_or("").to_string(),
			input.scheduled_at.unwrap_or("").to_string(),
		]
		.join("\n"),
	);
	sha256(
		&[
			input.organization_id.to_string(),
			bare_email(input.from),
			recipients,
			crate::js::js_trim(input.subject).to_string(),
			body_hash,
		]
		.join("|"),
	)
}

fn duplicate_error(retry_after: i64) -> ApiError {
	ApiError::new(429, "Duplicate send blocked")
		.why("An identical email to the same recipient(s) was just sent. This looks like an accidental double-submit or burst spam run")
		.fix(format!(
			"Wait {retry_after} seconds and retry only if the recipient really needs a second copy. Use a unique Idempotency-Key header for safe retries"
		))
}

fn velocity_error(retry_after: i64, email: &str) -> ApiError {
	ApiError::new(429, "Recipient velocity limit reached")
		.why(format!(
			"More than {RECIPIENT_VELOCITY_MAX} emails to {email} within {RECIPIENT_VELOCITY_WINDOW_SECONDS}s from this organization"
		))
		.fix(format!(
			"Wait {retry_after} seconds before emailing {email} again. Batch follow-ups into a single message instead of rapid re-sends"
		))
}

/// `DuplicateGuardHandle`: forget this send's fingerprint when it failed
/// before KumoMTA accepted it.
#[derive(Debug, Default)]
pub struct DuplicateGuardHandle {
	/// The fingerprint key this send created, if it owns one.
	pub owned_key: Option<String>,
}

impl DuplicateGuardHandle {
	/// `handle.release()`: best effort (`EXPIRE key 0` deletes it); worst
	/// case the key ages out on its own TTL.
	pub async fn release(&self, redis: &impl DuplicateGuardRedis) {
		if let Some(key) = &self.owned_key {
			let _ = redis.expire(key, 0).await;
		}
	}
}

enum Failure {
	/// Our own 429s, re-thrown.
	Blocked(ApiError),
	/// Redis infra failures, swallowed (fail-open).
	Redis,
}

impl From<anyhow::Error> for Failure {
	fn from(_: anyhow::Error) -> Self {
		Self::Redis
	}
}

async fn check(
	redis: &impl DuplicateGuardRedis,
	organization_id: &str,
	fp_key: Option<&str>,
	to_bare: &[String],
	handle: &mut DuplicateGuardHandle,
) -> Result<(), Failure> {
	if let Some(fp_key) = fp_key {
		let fp_count = redis.increment(fp_key).await?;
		if fp_count == 1 {
			handle.owned_key = Some(fp_key.to_string());
			redis
				.expire(fp_key, DUPLICATE_FINGERPRINT_TTL_SECONDS)
				.await?;
		} else {
			return Err(Failure::Blocked(duplicate_error(
				DUPLICATE_FINGERPRINT_TTL_SECONDS,
			)));
		}
	}

	// Per-recipient velocity (To only — CC/BCC fan-out is legitimate bulk).
	for email in to_bare {
		let v_key = format!("dup:send:org:{organization_id}:rcpt:{}", sha256(email));
		let count = redis.increment(&v_key).await?;
		if count == 1 {
			redis
				.expire(&v_key, RECIPIENT_VELOCITY_WINDOW_SECONDS)
				.await?;
		} else if count > RECIPIENT_VELOCITY_MAX {
			handle.release(redis).await;
			return Err(Failure::Blocked(velocity_error(
				RECIPIENT_VELOCITY_WINDOW_SECONDS,
				email,
			)));
		}
	}
	Ok(())
}

/// `assertNotDuplicateBurst`: 429 on a duplicate or a velocity breach;
/// Redis failures pass (fail-open).
pub async fn assert_not_duplicate_burst(
	redis: &impl DuplicateGuardRedis,
	input: DuplicateInput<'_>,
) -> Result<DuplicateGuardHandle, ApiError> {
	let to_bare = to_list(input.to);
	// Suppression-filtered sends can reach here with an empty To only when
	// the caller bypasses step-2b; nothing to fingerprint — skip silently.
	if to_bare.is_empty() {
		return Ok(DuplicateGuardHandle::default());
	}

	let fp_key = match input.idempotency_key {
		Some(key) if !key.is_empty() => None,
		_ => Some(format!(
			"dup:send:org:{}:fp:{}",
			input.organization_id,
			build_duplicate_fingerprint(&input)
		)),
	};

	let mut handle = DuplicateGuardHandle::default();
	match check(
		redis,
		input.organization_id,
		fp_key.as_deref(),
		&to_bare,
		&mut handle,
	)
	.await
	{
		Err(Failure::Blocked(error)) => Err(error),
		Ok(()) | Err(Failure::Redis) => Ok(handle),
	}
}

#[cfg(test)]
mod tests {
	use std::{collections::HashMap, sync::Mutex};

	use serde_json::json;

	use super::*;

	/// `memoryRedis`: a non-positive TTL deletes the key, as in Redis.
	#[derive(Default)]
	struct MemoryRedis {
		counts: Mutex<HashMap<String, i64>>,
		fail: bool,
	}

	impl DuplicateGuardRedis for MemoryRedis {
		async fn increment(&self, raw_key: &str) -> anyhow::Result<i64> {
			if self.fail {
				anyhow::bail!("redis down");
			}
			let mut counts = self.counts.lock().unwrap();
			let next = counts.get(raw_key).copied().unwrap_or(0) + 1;
			counts.insert(raw_key.to_string(), next);
			Ok(next)
		}

		async fn expire(&self, raw_key: &str, seconds: i64) -> anyhow::Result<()> {
			if seconds <= 0 {
				self.counts.lock().unwrap().remove(raw_key);
			}
			Ok(())
		}
	}

	struct Base {
		organization_id: &'static str,
		from: &'static str,
		to: OneOrMany,
		subject: String,
		html: Option<&'static str>,
		text: Option<&'static str>,
		template: Option<TemplateRef>,
		attachments: Option<Vec<AttachmentInput>>,
		idempotency_key: Option<&'static str>,
	}

	fn base() -> Base {
		Base {
			organization_id: "org_123",
			from: "news@acme.com",
			to: OneOrMany::One("victim@example.com".into()),
			subject: "Hello".into(),
			html: Some("<p>Hi</p>"),
			text: Some("Hi"),
			template: None,
			attachments: None,
			idempotency_key: None,
		}
	}

	impl Base {
		fn input(&self) -> DuplicateInput<'_> {
			DuplicateInput {
				organization_id: self.organization_id,
				from: self.from,
				to: Some(&self.to),
				cc: None,
				bcc: None,
				subject: &self.subject,
				html: self.html,
				text: self.text,
				template: self.template.as_ref(),
				attachments: self.attachments.as_deref(),
				thread_id: None,
				scheduled_at: None,
				idempotency_key: self.idempotency_key,
			}
		}

		fn fp(&self) -> String {
			build_duplicate_fingerprint(&self.input())
		}
	}

	#[test]
	fn fingerprint_is_stable_for_identical_sends() {
		assert_eq!(base().fp(), base().fp());
	}

	#[test]
	fn fingerprint_changes_when_content_changes() {
		let other = Base {
			subject: "Other".into(),
			..base()
		};
		assert_ne!(other.fp(), base().fp());
	}

	#[test]
	fn fingerprint_normalizes_display_name_and_case() {
		let b = Base {
			from: "News <NEWS@acme.com>",
			to: OneOrMany::One("Victim <VICTIM@example.com>".into()),
			..base()
		};
		assert_eq!(base().fp(), b.fp());
	}

	#[test]
	fn fingerprint_matches_the_ts_value() {
		// Both values computed with the TS `buildDuplicateFingerprint`.
		assert_eq!(
			base().fp(),
			"d32e09067841e4efe3550fe4ad6ae935a70fbd7a0519c5ce6bddc047e30447d8"
		);

		let to = OneOrMany::One("victim@example.com".into());
		let cc = OneOrMany::Many(vec!["Zed <z@x.io>".into(), "a@x.io".into()]);
		let template = TemplateRef {
			id: Some("tpl_1".into()),
			slug: None,
			variables: json!({ "b": 1.5, "a": "x\u{1}\"", "n": 10 })
				.as_object()
				.cloned(),
		};
		let attachments = [
			AttachmentInput {
				filename: Some("a.pdf".into()),
				content: Some(json!("abc")),
				..Default::default()
			},
			AttachmentInput {
				path: Some("u/b".into()),
				content: Some(json!({ "z": [1, null], "a": true })),
				content_id: Some("c1".into()),
				..Default::default()
			},
		];
		let input = DuplicateInput {
			organization_id: "org_123",
			from: "news@acme.com",
			to: Some(&to),
			cc: Some(&cc),
			bcc: None,
			subject: "Hello",
			html: None,
			text: None,
			template: Some(&template),
			attachments: Some(&attachments),
			thread_id: Some("t1"),
			scheduled_at: Some("2026-01-01T00:00:00Z"),
			idempotency_key: None,
		};
		assert_eq!(
			build_duplicate_fingerprint(&input),
			"15f2094d12b47707f45b91c5787250fd89b567feb5c22a3d59f8daac2650b7cf"
		);
	}

	#[test]
	fn stable_stringify_sorts_keys_and_prints_js_numbers() {
		let value = json!({"b": 1.0, "a": [true, null, "x\"y"], "c": {"z": 1e21, "y": 0.5}});
		assert_eq!(
			stable_stringify(&value),
			r#"{"a":[true,null,"x\"y"],"b":1,"c":{"y":0.5,"z":1e+21}}"#
		);
	}

	#[tokio::test]
	async fn allows_the_first_send() {
		let redis = MemoryRedis::default();
		assert!(
			assert_not_duplicate_burst(&redis, base().input())
				.await
				.is_ok()
		);
	}

	#[tokio::test]
	async fn blocks_an_identical_immediate_resend() {
		let redis = MemoryRedis::default();
		let b = base();
		assert_not_duplicate_burst(&redis, b.input()).await.unwrap();
		let err = assert_not_duplicate_burst(&redis, b.input())
			.await
			.unwrap_err();
		assert_eq!(err.status.as_u16(), 429);
		assert_eq!(err.body.message, "Duplicate send blocked");
	}

	#[tokio::test]
	async fn blocks_recipient_velocity_even_with_mutated_content() {
		let redis = MemoryRedis::default();
		for i in 0..3 {
			let b = Base {
				subject: format!("Ping {i}"),
				..base()
			};
			assert_not_duplicate_burst(&redis, b.input()).await.unwrap();
		}
		let b = Base {
			subject: "Ping 3".into(),
			..base()
		};
		let err = assert_not_duplicate_burst(&redis, b.input())
			.await
			.unwrap_err();
		assert_eq!(err.status.as_u16(), 429);
		assert_eq!(err.body.message, "Recipient velocity limit reached");
		// The velocity breach released the fingerprint this send created.
		assert!(
			!redis
				.counts
				.lock()
				.unwrap()
				.contains_key(&format!("dup:send:org:org_123:fp:{}", b.fp()))
		);
	}

	#[tokio::test]
	async fn different_orgs_do_not_share_fingerprint_state() {
		let redis = MemoryRedis::default();
		assert_not_duplicate_burst(&redis, base().input())
			.await
			.unwrap();
		let other = Base {
			organization_id: "org_other",
			..base()
		};
		assert_not_duplicate_burst(&redis, other.input())
			.await
			.unwrap();
	}

	#[tokio::test]
	async fn skips_empty_to_sends() {
		let redis = MemoryRedis::default();
		let b = Base {
			to: OneOrMany::Many(vec![]),
			..base()
		};
		assert!(assert_not_duplicate_burst(&redis, b.input()).await.is_ok());
		assert!(redis.counts.lock().unwrap().is_empty());
	}

	#[tokio::test]
	async fn redis_failures_fail_open() {
		let redis = MemoryRedis {
			fail: true,
			..Default::default()
		};
		assert!(
			assert_not_duplicate_burst(&redis, base().input())
				.await
				.is_ok()
		);
	}

	#[test]
	fn template_sends_with_different_variables_differ() {
		let with_name = |name: &str| Base {
			html: None,
			text: None,
			template: Some(TemplateRef {
				id: Some("tpl_1".into()),
				slug: None,
				variables: json!({ "name": name }).as_object().cloned(),
			}),
			..base()
		};
		assert_ne!(with_name("Ana").fp(), with_name("Ben").fp());
	}

	#[test]
	fn different_attachments_differ() {
		let with = |filename: &str, path: &str| Base {
			attachments: Some(vec![AttachmentInput {
				filename: Some(filename.into()),
				path: Some(path.into()),
				..Default::default()
			}]),
			..base()
		};
		assert_ne!(with("a.pdf", "u/a.pdf").fp(), with("b.pdf", "u/b.pdf").fp());
	}

	#[tokio::test]
	async fn a_unique_idempotency_key_skips_the_identical_content_check() {
		let redis = MemoryRedis::default();
		let k1 = Base {
			idempotency_key: Some("k1"),
			..base()
		};
		let k2 = Base {
			idempotency_key: Some("k2"),
			..base()
		};
		assert_not_duplicate_burst(&redis, k1.input())
			.await
			.unwrap();
		assert!(assert_not_duplicate_burst(&redis, k2.input()).await.is_ok());
	}

	#[tokio::test]
	async fn releasing_after_a_failed_send_lets_the_retry_through() {
		let redis = MemoryRedis::default();
		let first = assert_not_duplicate_burst(&redis, base().input())
			.await
			.unwrap();
		first.release(&redis).await;
		assert!(
			assert_not_duplicate_burst(&redis, base().input())
				.await
				.is_ok()
		);
	}

	#[tokio::test]
	async fn without_release_an_identical_resend_is_still_blocked() {
		let redis = MemoryRedis::default();
		assert_not_duplicate_burst(&redis, base().input())
			.await
			.unwrap();
		let err = assert_not_duplicate_burst(&redis, base().input())
			.await
			.unwrap_err();
		assert_eq!(err.status.as_u16(), 429);
	}
}
