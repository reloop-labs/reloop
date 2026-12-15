//! Domain ownership across organizations: `@reloop/db/domain-ownership`
//! (constants, `findDomainInOtherOrgs`, `transferDomainOwnership`, the
//! latter as the workflow service ported it) and `src/lib/domain-ownership.ts`
//! (`isDomainHeldElsewhere`, `ensureOwnershipRecord`, `addOwnershipRecord`,
//! `publishDomainTransfers`).
//!
//! A domain belongs to one organization. Another org may still add it, but
//! then must publish an ownership TXT record to prove DNS control; verifying
//! it moves the domain to that org and removes it from everyone else.
//!
//! The `@reloop/db` half is `reloop_send::domain_ownership`, re-exported
//! here; this module adds the service's own `lib/domain-ownership.ts`.

pub use reloop_send::domain_ownership::{
	OWNERSHIP_RECORD_LABEL, TransferredDomain, generate_ownership_value, is_ownership_record_value,
	transfer_domain_ownership,
};
use reloop_service::bus::{Bus, events};
use serde_json::json;
use sqlx::{PgConnection, Row};

use crate::shared::{
	domain_formatter::get_domain_sub_string,
	rows::{new_dns_record_id, now},
};

/// `domainName.trim().toLowerCase().replace(/\.$/, "")`.
pub fn normalize_domain_name(domain_name: &str) -> String {
	let lower = domain_name.trim().to_lowercase();
	lower.strip_suffix('.').map(str::to_string).unwrap_or(lower)
}

/// A live row for the same domain name in another organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherOrgDomain {
	pub id: String,
	pub organization_id: String,
	pub status: String,
}

/// `findDomainInOtherOrgs`: live rows for this domain name held by other
/// organizations.
pub async fn find_domain_in_other_orgs(
	conn: &mut PgConnection,
	domain_name: &str,
	organization_id: &str,
) -> sqlx::Result<Vec<OtherOrgDomain>> {
	let rows = sqlx::query(
		"SELECT id, organization_id, status::text AS status FROM domain \
		 WHERE lower(domain) = $1 AND organization_id <> $2 AND deleted_at IS NULL",
	)
	.bind(normalize_domain_name(domain_name))
	.bind(organization_id)
	.fetch_all(conn)
	.await?;
	rows.into_iter()
		.map(|row| {
			Ok(OtherOrgDomain {
				id: row.try_get("id")?,
				organization_id: row.try_get("organization_id")?,
				status: row.try_get("status")?,
			})
		})
		.collect()
}

/// `isDomainHeldElsewhere`.
pub async fn is_domain_held_elsewhere(
	conn: &mut PgConnection,
	domain_name: &str,
	organization_id: &str,
) -> sqlx::Result<bool> {
	Ok(
		!find_domain_in_other_orgs(conn, domain_name, organization_id)
			.await?
			.is_empty(),
	)
}

/// `OwnershipRecordTarget`.
#[derive(Debug, Clone, Copy)]
pub struct OwnershipTarget<'a> {
	pub domain_id: &'a str,
	pub organization_id: &'a str,
	pub user_id: &'a str,
	pub domain: &'a str,
}

/// `ensureOwnershipRecord`: if another org holds this domain, make sure
/// this row carries an ownership TXT the user must publish before the domain
/// can verify. Returns whether the domain is contested. Pass `&mut *tx` to
/// run inside a transaction, or `&mut *pool.acquire().await?`.
pub async fn ensure_ownership_record(
	conn: &mut PgConnection,
	target: OwnershipTarget<'_>,
) -> sqlx::Result<bool> {
	if !is_domain_held_elsewhere(conn, target.domain, target.organization_id).await? {
		return Ok(false);
	}
	add_ownership_record(conn, target).await?;
	Ok(true)
}

/// `addOwnershipRecord`: give this row an ownership TXT (a per-row token)
/// unless it has one. The domain verifies, and can go live, only once that
/// TXT resolves.
pub async fn add_ownership_record(
	conn: &mut PgConnection,
	target: OwnershipTarget<'_>,
) -> sqlx::Result<()> {
	let existing: Vec<String> = sqlx::query_scalar(
		"SELECT value FROM domain_dns_record \
		 WHERE domain_id = $1 AND record_type = 'TXT' AND deleted_at IS NULL",
	)
	.bind(target.domain_id)
	.fetch_all(&mut *conn)
	.await?;
	if existing
		.iter()
		.any(|value| is_ownership_record_value(value))
	{
		return Ok(());
	}
	let sub = get_domain_sub_string(target.domain);
	let name = if sub == "@" {
		OWNERSHIP_RECORD_LABEL.to_string()
	} else {
		format!("{OWNERSHIP_RECORD_LABEL}.{sub}")
	};
	let at = now();
	sqlx::query(
		"INSERT INTO domain_dns_record (id, domain_id, organization_id, user_id, domain, \
		 record_type, record_type_name, purpose, name, fqdn, value, status, ttl, \
		 created_at, updated_at) \
		 VALUES ($1, $2, $3, $4, $5, 'TXT', 'OWNERSHIP', 'sending', $6, $7, $8, 'pending', \
		 'Auto', $9, $9)",
	)
	.bind(new_dns_record_id())
	.bind(target.domain_id)
	.bind(target.organization_id)
	.bind(target.user_id)
	.bind(target.domain)
	.bind(name)
	.bind(format!("{OWNERSHIP_RECORD_LABEL}.{}", target.domain))
	.bind(generate_ownership_value())
	.bind(at)
	.execute(conn)
	.await?;
	Ok(())
}

/// `publishDomainTransfers`: tell each previous holder their domain moved
/// (`domain.deleted`, `{domainId, domain, organizationId}`).
pub async fn publish_domain_transfers(
	bus: &Bus,
	transferred: &[TransferredDomain],
) -> anyhow::Result<()> {
	for row in transferred {
		bus.publish(
			events::DOMAIN_DELETED,
			&json!({
				"domainId": row.domain_id,
				"domain": row.domain,
				"organizationId": row.organization_id,
			}),
		)
		.await?;
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn normalizes_domain_names() {
		assert_eq!(normalize_domain_name(" Example.COM. "), "example.com");
	}
}
