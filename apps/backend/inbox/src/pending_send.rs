//! `lib/pending-send-authorization.ts`: may a queued send still go out?
//!
//! Scheduled sends and undo-window sends are checked against the API key's
//! scope when they are queued, but the cron flushes them later with the
//! internal secret. If the key was disabled, deleted, expired or restricted
//! in the meantime, the email must not be sent. Sends queued from a
//! dashboard session (no `apiKeyId`) are not affected.

use chrono::{DateTime, NaiveDateTime, Utc};
use reloop_service::scope::{self, SenderScope};
use sqlx::PgPool;

/// `PendingKeyState` (non-null): the `apikey` columns the check reads.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PendingKeyState {
	pub enabled: bool,
	pub deleted_at: Option<NaiveDateTime>,
	pub expires_at: Option<NaiveDateTime>,
	pub organization_id: Option<String>,
}

/// `pendingSendBlockReason` (pure): why the queued send must be blocked,
/// or `None` if it may be sent. `key` is `None` when the key row is gone.
pub fn pending_send_block_reason(
	organization_id: &str,
	from_address: Option<&str>,
	key: Option<&PendingKeyState>,
	key_scope: &SenderScope,
	now: DateTime<Utc>,
) -> Option<String> {
	let Some(key) = key.filter(|k| k.deleted_at.is_none()) else {
		return Some("The API key that queued this email was deleted before it was sent.".into());
	};
	if key.organization_id.as_deref() != Some(organization_id) {
		return Some(
			"The API key that queued this email no longer belongs to this organization.".into(),
		);
	}
	if !key.enabled {
		return Some("The API key that queued this email was disabled before it was sent.".into());
	}
	if let Some(expires_at) = key.expires_at
		&& expires_at.and_utc().timestamp_millis() <= now.timestamp_millis()
	{
		return Some("The API key that queued this email expired before it was sent.".into());
	}
	// `!input.fromAddress`: a missing or empty address.
	let Some(from_address) = from_address.filter(|a| !a.is_empty()) else {
		return Some("The sending mailbox no longer exists.".into());
	};
	if !key_scope.allows_address(from_address) {
		return Some(format!(
			"The API key that queued this email is no longer allowed to send from {from_address}."
		));
	}
	None
}

/// `checkPendingSendAuthorization`: load the key, mailbox and scope, then
/// decide. Session sends (no or empty `api_key_id`) always pass.
pub async fn check_pending_send_authorization(
	db: &PgPool,
	organization_id: &str,
	mailbox_id: &str,
	api_key_id: Option<&str>,
) -> sqlx::Result<Option<String>> {
	let Some(api_key_id) = api_key_id.filter(|id| !id.is_empty()) else {
		return Ok(None);
	};

	let key: Option<PendingKeyState> = sqlx::query_as(
		"SELECT enabled, deleted_at, expires_at, organization_id FROM apikey WHERE id = $1 LIMIT 1",
	)
	.bind(api_key_id)
	.fetch_optional(db)
	.await?;

	let from_address: Option<String> = sqlx::query_scalar(
		"SELECT email FROM mailbox WHERE id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(mailbox_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await?;

	let key_scope = if key.is_some() {
		scope::load(db, api_key_id).await?
	} else {
		// `{ restricted: true, entries: [] }`
		SenderScope::Restricted {
			domains: Vec::new(),
			addresses: Vec::new(),
		}
	};

	Ok(pending_send_block_reason(
		organization_id,
		from_address.as_deref(),
		key.as_ref(),
		&key_scope,
		Utc::now(),
	))
}

#[cfg(test)]
mod tests {
	use reloop_service::scope::ScopeEntry;

	use super::*;

	/// `test/pending-send-and-ws-scope.test.ts` (`pendingSendBlockReason`,
	/// `checkPendingSendAuthorization`).
	fn now() -> DateTime<Utc> {
		"2026-10-26T12:00:00Z".parse().unwrap()
	}

	fn at(value: &str) -> NaiveDateTime {
		value.parse::<DateTime<Utc>>().unwrap().naive_utc()
	}

	fn unrestricted() -> SenderScope {
		SenderScope::from_entries([])
	}

	fn agents_only() -> SenderScope {
		SenderScope::from_entries([ScopeEntry {
			domain: "agents.acme.com".into(),
			email: None,
			domain_deleted: false,
		}])
	}

	fn active_key() -> PendingKeyState {
		PendingKeyState {
			enabled: true,
			deleted_at: None,
			expires_at: None,
			organization_id: Some("org_1".into()),
		}
	}

	fn reason(
		key: Option<PendingKeyState>,
		key_scope: SenderScope,
		from_address: Option<&str>,
	) -> Option<String> {
		pending_send_block_reason("org_1", from_address, key.as_ref(), &key_scope, now())
	}

	fn reason_default(key: Option<PendingKeyState>) -> Option<String> {
		reason(key, unrestricted(), Some("bot@agents.acme.com"))
	}

	fn contains(reason: Option<String>, needle: &str) -> bool {
		reason.is_some_and(|r| r.contains(needle))
	}

	#[test]
	fn allows_an_active_key_that_still_covers_the_address() {
		assert_eq!(reason_default(Some(active_key())), None);
		assert_eq!(
			reason(
				Some(active_key()),
				agents_only(),
				Some("bot@agents.acme.com")
			),
			None
		);
	}

	#[test]
	fn blocks_a_deleted_key() {
		assert!(contains(reason_default(None), "deleted"));
		let deleted = PendingKeyState {
			deleted_at: Some(now().naive_utc()),
			..active_key()
		};
		assert!(contains(reason_default(Some(deleted)), "deleted"));
	}

	#[test]
	fn blocks_a_disabled_key() {
		let disabled = PendingKeyState {
			enabled: false,
			..active_key()
		};
		assert!(contains(reason_default(Some(disabled)), "disabled"));
	}

	#[test]
	fn blocks_an_expired_key() {
		let expired = PendingKeyState {
			expires_at: Some(at("2026-10-26T11:59:59Z")),
			..active_key()
		};
		assert!(contains(reason_default(Some(expired)), "expired"));
	}

	#[test]
	fn allows_a_key_that_expires_later() {
		let later = PendingKeyState {
			expires_at: Some(at("2026-10-27T00:00:00Z")),
			..active_key()
		};
		assert_eq!(reason_default(Some(later)), None);
	}

	#[test]
	fn blocks_a_key_from_another_organization() {
		let other = PendingKeyState {
			organization_id: Some("org_2".into()),
			..active_key()
		};
		assert!(contains(reason_default(Some(other)), "organization"));
	}

	#[test]
	fn blocks_when_the_key_was_restricted_away_from_the_address() {
		assert!(contains(
			reason(Some(active_key()), agents_only(), Some("support@acme.com")),
			"support@acme.com"
		));
	}

	#[test]
	fn blocks_when_the_mailbox_is_gone() {
		assert!(contains(
			reason(Some(active_key()), unrestricted(), None),
			"mailbox"
		));
	}

	#[tokio::test]
	async fn sends_queued_from_a_session_are_never_blocked() {
		// Never connects: a session send returns before any query.
		let db = PgPool::connect_lazy("postgres://unused@127.0.0.1:1/unused").unwrap();
		assert_eq!(
			check_pending_send_authorization(&db, "org_1", "mbx_1", None)
				.await
				.unwrap(),
			None
		);
	}
}
