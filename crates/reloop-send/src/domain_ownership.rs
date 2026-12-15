//! `@reloop/db/domain-ownership` (`OWNERSHIP_RECORD_LABEL`,
//! `OWNERSHIP_VALUE_PREFIX`, `isOwnershipRecordValue`,
//! `generateOwnershipValue`, `findDomainInOtherOrgs`,
//! `transferDomainOwnership`), as far as
//! [`crate::ensure_sending_domain_verified`] needs it.
//!
//! A domain belongs to one organization. Another org may still add it, but
//! then must publish the ownership TXT record to prove DNS control;
//! verifying it moves the domain to that org and removes it from everyone
//! else.

use chrono::NaiveDateTime;
use sqlx::{FromRow, PgPool};

/// `OWNERSHIP_RECORD_LABEL`.
pub const OWNERSHIP_RECORD_LABEL: &str = "_reloop-verification";
/// `OWNERSHIP_VALUE_PREFIX`.
pub const OWNERSHIP_VALUE_PREFIX: &str = "reloop-verification=";

/// `isOwnershipRecordValue`.
pub fn is_ownership_record_value(value: &str) -> bool {
	value.starts_with(OWNERSHIP_VALUE_PREFIX)
}

/// `generateOwnershipValue`: the prefix plus 16 random bytes in hex.
pub fn generate_ownership_value() -> String {
	format!(
		"{OWNERSHIP_VALUE_PREFIX}{}",
		hex::encode(rand::random::<[u8; 16]>())
	)
}

/// A row of [`find_domain_in_other_orgs`].
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct OtherOrgDomain {
	pub id: String,
	pub organization_id: String,
	/// `domain_status` as text.
	pub status: String,
}

/// `findDomainInOtherOrgs`: live (not deleted) rows for this domain name held
/// by other organizations.
pub async fn find_domain_in_other_orgs(
	db: &PgPool,
	domain_name: &str,
	organization_id: &str,
) -> sqlx::Result<Vec<OtherOrgDomain>> {
	let lowered = domain_name.trim().to_lowercase();
	let normalized = lowered.strip_suffix('.').unwrap_or(&lowered);
	sqlx::query_as(
		"SELECT id, organization_id, status::text AS status FROM domain \
		 WHERE lower(domain) = $1 AND organization_id <> $2 AND deleted_at IS NULL",
	)
	.bind(normalized)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// `TransferredDomain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferredDomain {
	pub domain_id: String,
	pub organization_id: String,
	pub domain: String,
}

/// `transferDomainOwnership`: call when `domain_id` has just proven DNS
/// control. Soft-deletes the same domain name in every other organization,
/// with its DNS records, and disables mailboxes on it so inbound mail stops
/// reaching the old org. Returns the removed rows; the caller publishes
/// `domain.deleted` for each.
pub async fn transfer_domain_ownership(
	db: &PgPool,
	domain_id: &str,
	organization_id: &str,
	domain_name: &str,
) -> anyhow::Result<Vec<TransferredDomain>> {
	let others = find_domain_in_other_orgs(db, domain_name, organization_id).await?;
	let ids: Vec<String> = others
		.iter()
		.map(|row| row.id.clone())
		.filter(|id| id != domain_id)
		.collect();
	if ids.is_empty() {
		return Ok(Vec::new());
	}

	let now: NaiveDateTime = reloop_service::billing::now_millis();
	let mut tx = db.begin().await?;
	sqlx::query(
		"UPDATE domain SET deleted_at = $2, updated_at = $2 \
		 WHERE id = ANY($1) AND deleted_at IS NULL",
	)
	.bind(&ids)
	.bind(now)
	.execute(&mut *tx)
	.await?;
	sqlx::query(
		"UPDATE domain_dns_record SET deleted_at = $2, updated_at = $2 \
		 WHERE domain_id = ANY($1) AND deleted_at IS NULL",
	)
	.bind(&ids)
	.bind(now)
	.execute(&mut *tx)
	.await?;
	// `updated_at`: drizzle's `$onUpdate` on the mailbox table.
	sqlx::query(
		"UPDATE mailbox SET status = 'disabled', updated_at = $2 \
		 WHERE domain_id = ANY($1) AND status = 'active'",
	)
	.bind(&ids)
	.bind(reloop_service::billing::now_millis())
	.execute(&mut *tx)
	.await?;
	tx.commit().await?;

	Ok(others
		.into_iter()
		.filter(|row| ids.contains(&row.id))
		.map(|row| TransferredDomain {
			domain_id: row.id,
			organization_id: row.organization_id,
			domain: domain_name.to_string(),
		})
		.collect())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ownership_values() {
		assert!(is_ownership_record_value("reloop-verification=abc123"));
		assert!(!is_ownership_record_value("v=spf1 -all"));
		let value = generate_ownership_value();
		assert!(is_ownership_record_value(&value));
		assert_eq!(value.len(), OWNERSHIP_VALUE_PREFIX.len() + 32);
	}
}
