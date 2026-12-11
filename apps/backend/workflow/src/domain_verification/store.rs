//! SQL for domain verification. `domain`, `domain_dns_record` and `mailbox`
//! have drizzle `$onUpdate` on `updated_at`, so every update here sets it.

use chrono::NaiveDateTime;
use sqlx::{PgPool, Row};

use crate::webhooks::store::now_ms;

/// The domain and the settings that decide which records must verify.
#[derive(Debug, Clone)]
pub struct DomainForVerify {
	pub domain: String,
	pub status: String,
	pub system_verified: bool,
	pub verification_failed_reason: Option<String>,
	pub uses_relay: bool,
	pub sending_enabled: bool,
	pub receiving_enabled: bool,
	pub tracking_enabled: bool,
}

#[derive(Debug, Clone)]
pub struct DnsRecord {
	pub id: String,
	pub record_type: String,
	pub value: String,
	pub fqdn: String,
	pub priority: Option<i32>,
	pub purpose: Option<String>,
}

/// The live domain of this organization with its live DNS records (in
/// creation order, so "the first record of a kind" is stable).
pub async fn domain_with_records(
	db: &PgPool,
	domain_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<(DomainForVerify, Vec<DnsRecord>)>> {
	let Some(row) = sqlx::query(
		"SELECT domain, status::text AS status, system_verified, verification_failed_reason, \
		 (smtp_provider_id IS NOT NULL) AS uses_relay, is_sending_email_enabled, \
		 is_receiving_email_enabled, (is_click_tracking_enabled OR is_open_tracking_enabled) AS tracking \
		 FROM domain WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL",
	)
	.bind(domain_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await?
	else {
		return Ok(None);
	};
	let domain = DomainForVerify {
		domain: row.try_get("domain")?,
		status: row.try_get("status")?,
		system_verified: row.try_get("system_verified")?,
		verification_failed_reason: row.try_get("verification_failed_reason")?,
		uses_relay: row.try_get("uses_relay")?,
		sending_enabled: row.try_get("is_sending_email_enabled")?,
		receiving_enabled: row.try_get("is_receiving_email_enabled")?,
		tracking_enabled: row.try_get("tracking")?,
	};
	let records = sqlx::query(
		"SELECT id, record_type::text AS record_type, value, fqdn, priority, purpose::text AS purpose \
		 FROM domain_dns_record WHERE domain_id = $1 AND deleted_at IS NULL ORDER BY created_at, id",
	)
	.bind(domain_id)
	.fetch_all(db)
	.await?
	.into_iter()
	.map(|row| {
		Ok(DnsRecord {
			id: row.try_get("id")?,
			record_type: row.try_get("record_type")?,
			value: row.try_get("value")?,
			fqdn: row.try_get("fqdn")?,
			priority: row.try_get("priority")?,
			purpose: row.try_get("purpose")?,
		})
	})
	.collect::<sqlx::Result<Vec<_>>>()?;
	Ok(Some((domain, records)))
}

/// `markDomainFailed` (a required record is not even configured).
pub async fn mark_domain_failed(db: &PgPool, domain_id: &str, reason: &str) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain SET status = 'failed', system_verified = false, verification_failed_reason = $2, \
		 updated_at = $3 WHERE id = $1",
	)
	.bind(domain_id)
	.bind(reason)
	.bind(now_ms())
	.execute(db)
	.await?;
	Ok(())
}

/// Record statuses after a run: checked records `active` / `failed`,
/// records not checked this time back to `pending`.
pub async fn update_record_statuses(
	db: &PgPool,
	active: &[String],
	failed: &[String],
	inactive: &[String],
) -> sqlx::Result<()> {
	let now = now_ms();
	let mut tx = db.begin().await?;
	for (ids, status) in [(active, "active"), (failed, "failed")] {
		if ids.is_empty() {
			continue;
		}
		sqlx::query(
			"UPDATE domain_dns_record SET status = $2::domain_status, updated_at = $3 WHERE id = ANY($1)",
		)
		.bind(ids)
		.bind(status)
		.bind(now)
		.execute(&mut *tx)
		.await?;
	}
	if !inactive.is_empty() {
		sqlx::query(
			"UPDATE domain_dns_record SET status = 'pending', verification_error = NULL, updated_at = $2 \
			 WHERE id = ANY($1)",
		)
		.bind(inactive)
		.bind(now)
		.execute(&mut *tx)
		.await?;
	}
	tx.commit().await
}

pub async fn mark_domain_verified(
	db: &PgPool,
	domain_id: &str,
	is_tracking_domain: bool,
) -> sqlx::Result<()> {
	let now = now_ms();
	sqlx::query(
		"UPDATE domain SET status = 'active', system_verified = true, user_verified_domain = true, \
		 last_verified_at = $2, verification_failed_reason = NULL, is_tracking_domain = $3, updated_at = $2 \
		 WHERE id = $1",
	)
	.bind(domain_id)
	.bind(now)
	.bind(is_tracking_domain)
	.execute(db)
	.await?;
	Ok(())
}

/// The last attempt failed.
pub async fn mark_domain_failed_final(
	db: &PgPool,
	domain_id: &str,
	reason: &str,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain SET status = 'failed', system_verified = false, verification_failed_reason = $2, \
		 is_tracking_domain = false, updated_at = $3 WHERE id = $1",
	)
	.bind(domain_id)
	.bind(reason)
	.bind(now_ms())
	.execute(db)
	.await?;
	Ok(())
}

/// A domain removed from another organization by an ownership transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferredDomain {
	pub domain_id: String,
	pub organization_id: String,
	pub domain: String,
}

/// `transferDomainOwnership`: `domain_id` has just proven DNS control, so
/// the same domain name is soft-deleted in every other organization, with
/// its DNS records, and its mailboxes are disabled. Returns the removed
/// rows; the caller publishes `domain.deleted` for each.
pub async fn transfer_domain_ownership(
	db: &PgPool,
	domain_id: &str,
	organization_id: &str,
	domain_name: &str,
) -> sqlx::Result<Vec<TransferredDomain>> {
	let lowered = domain_name.trim().to_lowercase();
	let normalized = lowered.strip_suffix('.').unwrap_or(&lowered);
	let now = now_ms();
	let mut tx = db.begin().await?;
	// One statement picks and deletes the rows, so the rows reported are
	// exactly the rows removed.
	let rows = sqlx::query(
		"UPDATE domain SET deleted_at = $4, updated_at = $4 \
		 WHERE lower(domain) = $1 AND organization_id <> $2 AND id <> $3 AND deleted_at IS NULL \
		 RETURNING id, organization_id",
	)
	.bind(normalized)
	.bind(organization_id)
	.bind(domain_id)
	.bind(now)
	.fetch_all(&mut *tx)
	.await?;
	let removed: Vec<TransferredDomain> = rows
		.into_iter()
		.map(|row| {
			Ok(TransferredDomain {
				domain_id: row.try_get("id")?,
				organization_id: row.try_get("organization_id")?,
				domain: domain_name.to_string(),
			})
		})
		.collect::<sqlx::Result<_>>()?;
	if removed.is_empty() {
		tx.rollback().await?;
		return Ok(removed);
	}
	let ids: Vec<&str> = removed.iter().map(|r| r.domain_id.as_str()).collect();
	sqlx::query(
		"UPDATE domain_dns_record SET deleted_at = $2, updated_at = $2 \
		 WHERE domain_id = ANY($1) AND deleted_at IS NULL",
	)
	.bind(&ids)
	.bind(now)
	.execute(&mut *tx)
	.await?;
	sqlx::query(
		"UPDATE mailbox SET status = 'disabled', updated_at = $2 WHERE domain_id = ANY($1) AND status = 'active'",
	)
	.bind(&ids)
	.bind(now)
	.execute(&mut *tx)
	.await?;
	tx.commit().await?;
	Ok(removed)
}

/// The admin sending-block columns.
#[derive(Debug, Clone)]
pub struct SendingBlock {
	pub blocked_at: Option<NaiveDateTime>,
	pub message: Option<String>,
	pub source: Option<String>,
}

pub async fn sending_block(db: &PgPool, domain_id: &str) -> sqlx::Result<Option<SendingBlock>> {
	let row = sqlx::query(
		"SELECT sending_blocked_at, sending_blocked_message, sending_blocked_source FROM domain WHERE id = $1",
	)
	.bind(domain_id)
	.fetch_optional(db)
	.await?;
	row.map(|row| {
		Ok(SendingBlock {
			blocked_at: row.try_get("sending_blocked_at")?,
			message: row.try_get("sending_blocked_message")?,
			source: row.try_get("sending_blocked_source")?,
		})
	})
	.transpose()
}

pub async fn set_spamhaus_block(
	db: &PgPool,
	domain_id: &str,
	existing: Option<NaiveDateTime>,
	message: &str,
) -> sqlx::Result<()> {
	let now = now_ms();
	sqlx::query(
		"UPDATE domain SET sending_blocked_at = $2, sending_blocked_message = $3, \
		 sending_blocked_source = 'spamhaus', updated_at = $4 WHERE id = $1",
	)
	.bind(domain_id)
	.bind(existing.unwrap_or(now))
	.bind(message)
	.bind(now)
	.execute(db)
	.await?;
	Ok(())
}

pub async fn clear_spamhaus_block(db: &PgPool, domain_id: &str) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain SET sending_blocked_at = NULL, sending_blocked_message = NULL, \
		 sending_blocked_source = NULL, updated_at = $2 WHERE id = $1 AND sending_blocked_source = 'spamhaus'",
	)
	.bind(domain_id)
	.bind(now_ms())
	.execute(db)
	.await?;
	Ok(())
}
