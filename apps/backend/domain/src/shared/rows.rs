//! `domain` and `domain_dns_record` rows, and the queries more than one
//! route group runs on them (TS: `db.query.domain.findFirst({ with: {
//! dnsRecords: { columns: { privateKey: false }, where: deletedAt IS NULL } } })`,
//! used by get-domain, verify-dns step 1, forward-dns, update, ...).
//!
//! Timestamps are `timestamp` (no time zone) holding UTC: read as
//! `NaiveDateTime`, write [`now`] (millisecond precision, like a JS `Date`),
//! format with `reloop_service::billing::iso`. `domain` and
//! `domain_dns_record` have drizzle `$onUpdate(() => new Date())` on
//! `updated_at`, so every UPDATE written in Rust must set `updated_at` too.
//!
//! IDs: `domain_<cuid2>` and `dns_<cuid2>` ([`new_domain_id`],
//! [`new_dns_record_id`]), generated in the app like drizzle's `$defaultFn`.

use chrono::NaiveDateTime;
use sqlx::{FromRow, PgExecutor};

/// Now, UTC, millisecond precision.
pub fn now() -> NaiveDateTime {
	reloop_service::billing::now_millis()
}

/// `domain_<cuid2>`.
pub fn new_domain_id() -> String {
	format!("domain_{}", cuid2::create_id())
}

/// `dns_<cuid2>`.
pub fn new_dns_record_id() -> String {
	format!("dns_{}", cuid2::create_id())
}

/// Every `domain` column, enums as text, in schema order.
pub const DOMAIN_COLUMNS: &str = "id, domain, organization_id, user_id, status::text AS status, \
	user_verified_domain, system_verified, custom_return_path, tracking_subdomain, \
	is_click_tracking_enabled, is_open_tracking_enabled, tls::text AS tls, smtp_provider_id, \
	is_tracking_domain, is_sending_email_enabled, is_receiving_email_enabled, \
	verification_failed_reason, deleted_at, last_verified_at, registered_at, \
	registration_age_checked_at, daily_cap_override, sending_blocked_at, \
	sending_blocked_message, sending_blocked_source, created_at, updated_at";

/// A `domain` row (`typeof schema.domain.$inferSelect`).
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct DomainRow {
	pub id: String,
	pub domain: String,
	pub organization_id: String,
	pub user_id: String,
	/// `pending`, `verifying`, `active`, `suspended`, `failed`.
	pub status: String,
	pub user_verified_domain: bool,
	pub system_verified: bool,
	pub custom_return_path: String,
	pub tracking_subdomain: String,
	pub is_click_tracking_enabled: bool,
	pub is_open_tracking_enabled: bool,
	/// `opportunistic` or `enforced`.
	pub tls: String,
	pub smtp_provider_id: Option<String>,
	pub is_tracking_domain: bool,
	pub is_sending_email_enabled: bool,
	pub is_receiving_email_enabled: bool,
	pub verification_failed_reason: Option<String>,
	pub deleted_at: Option<NaiveDateTime>,
	pub last_verified_at: Option<NaiveDateTime>,
	pub registered_at: Option<NaiveDateTime>,
	pub registration_age_checked_at: Option<NaiveDateTime>,
	pub daily_cap_override: Option<i32>,
	pub sending_blocked_at: Option<NaiveDateTime>,
	pub sending_blocked_message: Option<String>,
	pub sending_blocked_source: Option<String>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// Every `domain_dns_record` column except `private_key` (never loaded into
/// API or audit paths), enums as text, in schema order.
pub const DNS_RECORD_COLUMNS: &str = "id, domain_id, organization_id, user_id, \
	record_type::text AS record_type, name, status::text AS status, value, ttl, priority, \
	record_type_name::text AS record_type_name, purpose::text AS purpose, domain, fqdn, \
	verification_error, deleted_at, created_at, updated_at";

/// A `domain_dns_record` row without `private_key`.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct DnsRecordRow {
	pub id: String,
	pub domain_id: String,
	pub organization_id: String,
	pub user_id: String,
	/// `A`, `AAAA`, `CNAME`, `MX`, `TXT`.
	pub record_type: String,
	pub name: String,
	/// `pending`, `verifying`, `active`, `suspended`, `failed`.
	pub status: String,
	pub value: String,
	pub ttl: String,
	pub priority: Option<i32>,
	/// `MX`, `SPF`, `DKIM`, `DMARC`, `CNAME`, `OWNERSHIP`.
	pub record_type_name: String,
	/// `sending`, `receiving`, `tracking`.
	pub purpose: String,
	pub domain: String,
	pub fqdn: String,
	pub verification_error: Option<String>,
	pub deleted_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// A live domain of the organization.
pub async fn find_domain<'e>(
	db: impl PgExecutor<'e>,
	domain_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<DomainRow>> {
	sqlx::query_as(&format!(
		"SELECT {DOMAIN_COLUMNS} FROM domain \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL"
	))
	.bind(domain_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// The domain's live DNS records (no `private_key`). No `ORDER BY`, like
/// the drizzle relation.
pub async fn live_dns_records<'e>(
	db: impl PgExecutor<'e>,
	domain_id: &str,
) -> sqlx::Result<Vec<DnsRecordRow>> {
	sqlx::query_as(&format!(
		"SELECT {DNS_RECORD_COLUMNS} FROM domain_dns_record \
		 WHERE domain_id = $1 AND deleted_at IS NULL"
	))
	.bind(domain_id)
	.fetch_all(db)
	.await
}

/// A live domain of the organization with its live DNS records.
#[derive(Debug, Clone, PartialEq)]
pub struct DomainWithRecords {
	pub domain: DomainRow,
	pub dns_records: Vec<DnsRecordRow>,
}

/// The TS `findFirst({ where: id, organizationId, deletedAt IS NULL, with:
/// dnsRecords })`.
pub async fn find_domain_with_records(
	db: &sqlx::PgPool,
	domain_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<DomainWithRecords>> {
	let Some(domain) = find_domain(db, domain_id, organization_id).await? else {
		return Ok(None);
	};
	let dns_records = live_dns_records(db, &domain.id).await?;
	Ok(Some(DomainWithRecords {
		domain,
		dns_records,
	}))
}
