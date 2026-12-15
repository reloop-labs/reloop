//! SQL for the MTA endpoints (group `mta`). Each query is the drizzle
//! `findFirst` / `update` / `insert` of the TS controller it names.

use chrono::NaiveDateTime;
use sqlx::{FromRow, PgExecutor};

/// verify: `domain.status` of the organization's live domain `name`.
pub async fn domain_status<'e>(
	db: impl PgExecutor<'e>,
	name: &str,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"SELECT status::text FROM domain \
		 WHERE domain = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1",
	)
	.bind(name)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// imap-auth: the organization's active mailbox at `email`.
pub async fn active_org_mailbox_id<'e>(
	db: impl PgExecutor<'e>,
	email: &str,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"SELECT id FROM mailbox \
		 WHERE email = $1 AND organization_id = $2 AND status = 'active' LIMIT 1",
	)
	.bind(email)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// check-recipient: any active mailbox at `email`.
pub async fn active_mailbox_id<'e>(
	db: impl PgExecutor<'e>,
	email: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar("SELECT id FROM mailbox WHERE email = $1 AND status = 'active' LIMIT 1")
		.bind(email)
		.fetch_optional(db)
		.await
}

/// dkim-key: `columns: { id, status, smtpProviderId }`.
#[derive(Debug, Clone, FromRow)]
pub struct DkimDomain {
	pub id: String,
	pub status: String,
	pub smtp_provider_id: Option<String>,
}

pub async fn dkim_domain<'e>(
	db: impl PgExecutor<'e>,
	name: &str,
	organization_id: &str,
) -> sqlx::Result<Option<DkimDomain>> {
	sqlx::query_as(
		"SELECT id, status::text AS status, smtp_provider_id FROM domain \
		 WHERE domain = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1",
	)
	.bind(name)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// dkim-key: `columns: { name, privateKey, status }` of the live DKIM record.
#[derive(Debug, Clone, FromRow)]
pub struct DkimRecord {
	pub name: String,
	pub private_key: Option<String>,
	pub status: String,
}

pub async fn dkim_record<'e>(
	db: impl PgExecutor<'e>,
	domain_id: &str,
) -> sqlx::Result<Option<DkimRecord>> {
	sqlx::query_as(
		"SELECT name, private_key, status::text AS status FROM domain_dns_record \
		 WHERE domain_id = $1 AND record_type_name = 'DKIM' AND deleted_at IS NULL LIMIT 1",
	)
	.bind(domain_id)
	.fetch_optional(db)
	.await
}

/// store-raw: sets the raw MIME and its size on the organization's log;
/// the id when a row was updated.
pub async fn store_raw_message<'e>(
	db: impl PgExecutor<'e>,
	email_log_id: &str,
	organization_id: &str,
	raw_message: &str,
	size: i64,
	now: NaiveDateTime,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"UPDATE email_log SET raw_message = $1, size = $2, updated_at = $3 \
		 WHERE id = $4 AND organization_id = $5 RETURNING id",
	)
	.bind(raw_message)
	.bind(size)
	.bind(now)
	.bind(email_log_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// log-incoming: the domain columns the controller selects.
#[derive(Debug, Clone, FromRow)]
pub struct LogDomain {
	pub id: String,
	pub status: String,
	pub organization_id: String,
	pub is_click_tracking_enabled: bool,
	pub is_open_tracking_enabled: bool,
	pub is_tracking_domain: bool,
	pub tracking_subdomain: String,
	pub domain: String,
	pub system_verified: bool,
	pub tls: Option<String>,
	pub smtp_provider_id: Option<String>,
	pub created_at: NaiveDateTime,
	pub registered_at: Option<NaiveDateTime>,
	pub daily_cap_override: Option<i32>,
}

pub async fn log_domain<'e>(
	db: impl PgExecutor<'e>,
	name: &str,
	organization_id: &str,
) -> sqlx::Result<Option<LogDomain>> {
	sqlx::query_as(
		"SELECT id, status::text AS status, organization_id, is_click_tracking_enabled, \
		 is_open_tracking_enabled, is_tracking_domain, tracking_subdomain, domain, \
		 system_verified, tls::text AS tls, smtp_provider_id, created_at, registered_at, \
		 daily_cap_override FROM domain \
		 WHERE domain = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1",
	)
	.bind(name)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// log-incoming: the log a retry of the same Kumo queue entry created.
pub async fn email_log_by_provider_message_id<'e>(
	db: impl PgExecutor<'e>,
	provider_message_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"SELECT id FROM email_log \
		 WHERE provider_message_id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(provider_message_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// log-incoming: `organization_plan` `{ maxAttachmentBytes, planId }`.
pub async fn plan_attachment_limit<'e>(
	db: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Option<(i64, String)>> {
	sqlx::query_as(
		"SELECT max_attachment_bytes::bigint, plan_id::text FROM organization_plan \
		 WHERE organization_id = $1 LIMIT 1",
	)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// log-incoming: the new `email_log` row.
#[derive(Debug, Clone)]
pub struct NewEmailLog<'a> {
	pub id: &'a str,
	pub message_id: &'a str,
	pub rfc_message_id: Option<&'a str>,
	pub organization_id: &'a str,
	pub domain_id: &'a str,
	pub user_id: Option<&'a str>,
	pub apikey_id: Option<&'a str>,
	pub from_email: &'a str,
	pub to_emails: &'a [String],
	pub subject: &'a str,
	pub text_body: &'a str,
	pub html_body: &'a str,
	pub raw_message: Option<&'a str>,
	pub size: i64,
	pub provider: &'a str,
	pub provider_message_id: Option<&'a str>,
}

/// Inserts the row (`status: "pending"`, `source: "smtp"`); its id.
pub async fn insert_email_log<'e>(
	db: impl PgExecutor<'e>,
	row: &NewEmailLog<'_>,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"INSERT INTO email_log (id, message_id, rfc_message_id, organization_id, domain_id, \
		 user_id, apikey_id, from_email, to_emails, subject, text_body, html_body, raw_message, \
		 status, size, provider, provider_message_id, source) \
		 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, 'pending', $14, $15, \
		 $16, 'smtp') RETURNING id",
	)
	.bind(row.id)
	.bind(row.message_id)
	.bind(row.rfc_message_id)
	.bind(row.organization_id)
	.bind(row.domain_id)
	.bind(row.user_id)
	.bind(row.apikey_id)
	.bind(row.from_email)
	.bind(sqlx::types::Json(row.to_emails))
	.bind(row.subject)
	.bind(row.text_body)
	.bind(row.html_body)
	.bind(row.raw_message)
	.bind(row.size)
	.bind(row.provider)
	.bind(row.provider_message_id)
	.fetch_optional(db)
	.await
}
