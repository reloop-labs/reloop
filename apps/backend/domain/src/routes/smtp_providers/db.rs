//! SQL for SMTP providers (group `smtp_providers`).
//!
//! `smtp_provider.updated_at` has drizzle `$onUpdate`, so every UPDATE here
//! sets it; inserts leave `created_at` / `updated_at` to the column
//! defaults, as drizzle did. Enums are read as text and written with casts.

use chrono::NaiveDateTime;
use sqlx::{FromRow, PgConnection, PgExecutor, Row};

use crate::shared::rows::now;

/// `smtp_<cuid2>` (`createSmtpProviderId`).
pub fn new_smtp_provider_id() -> String {
	format!("smtp_{}", cuid2::create_id())
}

/// Every `smtp_provider` column, enums as text, in schema order.
pub const SMTP_PROVIDER_COLUMNS: &str = "id, organization_id, name, host, port, \
	security::text AS security, username, password_enc, status::text AS status, \
	last_tested_at, last_error, created_at, updated_at";

/// `typeof smtpProvider.$inferSelect` (`SmtpProviderRow`).
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct SmtpProviderRow {
	pub id: String,
	pub organization_id: String,
	pub name: String,
	pub host: String,
	pub port: i32,
	/// `starttls` or `none`.
	pub security: String,
	pub username: Option<String>,
	pub password_enc: Option<String>,
	/// `unverified`, `ok` or `failing`.
	pub status: String,
	pub last_tested_at: Option<NaiveDateTime>,
	pub last_error: Option<String>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// `db.query.smtpProvider.findFirst({ where: id })` (no organization: the
/// internal `/smtp-relay`).
pub async fn find_by_id<'e>(
	db: impl PgExecutor<'e>,
	id: &str,
) -> sqlx::Result<Option<SmtpProviderRow>> {
	sqlx::query_as(&format!(
		"SELECT {SMTP_PROVIDER_COLUMNS} FROM smtp_provider WHERE id = $1 LIMIT 1"
	))
	.bind(id)
	.fetch_optional(db)
	.await
}

/// `findOrgSmtpProvider`'s query.
pub async fn find_in_org<'e>(
	db: impl PgExecutor<'e>,
	organization_id: &str,
	id: &str,
) -> sqlx::Result<Option<SmtpProviderRow>> {
	sqlx::query_as(&format!(
		"SELECT {SMTP_PROVIDER_COLUMNS} FROM smtp_provider \
		 WHERE id = $1 AND organization_id = $2 LIMIT 1"
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// The organization's providers, oldest first.
pub async fn list_in_org<'e>(
	db: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Vec<SmtpProviderRow>> {
	sqlx::query_as(&format!(
		"SELECT {SMTP_PROVIDER_COLUMNS} FROM smtp_provider \
		 WHERE organization_id = $1 ORDER BY created_at ASC"
	))
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// `{ id, domain, smtpProviderId }` of live domains relayed through any of
/// `provider_ids` (`loadRelayDomains`; no `ORDER BY`, like the TS).
pub async fn relay_domains<'e>(
	db: impl PgExecutor<'e>,
	provider_ids: &[String],
) -> sqlx::Result<Vec<(String, String, Option<String>)>> {
	sqlx::query_as(
		"SELECT id, domain, smtp_provider_id FROM domain \
		 WHERE smtp_provider_id = ANY($1) AND deleted_at IS NULL",
	)
	.bind(provider_ids)
	.fetch_all(db)
	.await
}

/// `organizationPlan.findFirst({ columns: { planId, maxSmtpProviders } })`.
pub async fn org_plan_smtp_cap<'e>(
	db: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Option<(String, i32)>> {
	sqlx::query_as(
		"SELECT plan_id::text, max_smtp_providers FROM organization_plan \
		 WHERE organization_id = $1 LIMIT 1",
	)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// `pg_advisory_xact_lock(hashtext('smtp:<org>'))`.
pub async fn lock_org_quota(conn: &mut PgConnection, organization_id: &str) -> sqlx::Result<()> {
	sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
		.bind(format!("smtp:{organization_id}"))
		.execute(conn)
		.await?;
	Ok(())
}

/// `count()` of the organization's providers.
pub async fn count_in_org(conn: &mut PgConnection, organization_id: &str) -> sqlx::Result<i64> {
	sqlx::query_scalar("SELECT count(*) FROM smtp_provider WHERE organization_id = $1")
		.bind(organization_id)
		.fetch_one(conn)
		.await
}

/// What `createSmtpProviderController` inserts.
pub struct NewSmtpProvider<'a> {
	pub organization_id: &'a str,
	pub name: &'a str,
	pub host: &'a str,
	pub port: i32,
	pub security: &'a str,
	pub username: &'a str,
	pub password_enc: &'a str,
}

pub async fn insert(
	conn: &mut PgConnection,
	values: NewSmtpProvider<'_>,
) -> sqlx::Result<SmtpProviderRow> {
	sqlx::query_as(&format!(
		"INSERT INTO smtp_provider (id, organization_id, name, host, port, security, username, \
		 password_enc) VALUES ($1, $2, $3, $4, $5, $6::smtp_security, $7, $8) \
		 RETURNING {SMTP_PROVIDER_COLUMNS}"
	))
	.bind(new_smtp_provider_id())
	.bind(values.organization_id)
	.bind(values.name)
	.bind(values.host)
	.bind(values.port)
	.bind(values.security)
	.bind(values.username)
	.bind(values.password_enc)
	.fetch_one(conn)
	.await
}

/// The `update` object `updateSmtpProviderController` builds: `None` keeps
/// the column.
#[derive(Debug, Default, Clone)]
pub struct SmtpProviderUpdate {
	pub name: Option<String>,
	pub host: Option<String>,
	pub port: Option<i32>,
	pub security: Option<&'static str>,
	pub username: Option<String>,
	pub password_enc: Option<String>,
	/// `status = 'unverified', lastError = null` (a connection change).
	pub reset_status: bool,
}

pub async fn update_in_org(
	conn: &mut PgConnection,
	organization_id: &str,
	id: &str,
	update: &SmtpProviderUpdate,
) -> sqlx::Result<Option<SmtpProviderRow>> {
	sqlx::query_as(&format!(
		"UPDATE smtp_provider SET \
		 name = COALESCE($3, name), \
		 host = COALESCE($4, host), \
		 port = COALESCE($5, port), \
		 security = COALESCE($6::smtp_security, security), \
		 username = COALESCE($7, username), \
		 password_enc = COALESCE($8, password_enc), \
		 status = CASE WHEN $9 THEN 'unverified'::smtp_provider_status ELSE status END, \
		 last_error = CASE WHEN $9 THEN NULL ELSE last_error END, \
		 updated_at = $10 \
		 WHERE id = $1 AND organization_id = $2 \
		 RETURNING {SMTP_PROVIDER_COLUMNS}"
	))
	.bind(id)
	.bind(organization_id)
	.bind(update.name.as_deref())
	.bind(update.host.as_deref())
	.bind(update.port)
	.bind(update.security)
	.bind(update.username.as_deref())
	.bind(update.password_enc.as_deref())
	.bind(update.reset_status)
	.bind(now())
	.fetch_optional(conn)
	.await
}

/// `runSmtpProviderTest`'s write: the test result on the row.
pub async fn record_test_result<'e>(
	db: impl PgExecutor<'e>,
	id: &str,
	error: Option<&str>,
) -> sqlx::Result<Option<SmtpProviderRow>> {
	let at = now();
	sqlx::query_as(&format!(
		"UPDATE smtp_provider SET status = $2::smtp_provider_status, last_error = $3, \
		 last_tested_at = $4, updated_at = $4 WHERE id = $1 \
		 RETURNING {SMTP_PROVIDER_COLUMNS}"
	))
	.bind(id)
	.bind(if error.is_some() { "failing" } else { "ok" })
	.bind(error)
	.bind(at)
	.fetch_optional(db)
	.await
}

/// `deleteSmtpProviderController`'s transaction: soft-delete relay-only
/// domains (no live DKIM record), put the rest back to `pending` and delete
/// the provider. Returns the ids of the domains that fall back to Reloop
/// delivery.
pub async fn delete_provider(
	conn: &mut PgConnection,
	organization_id: &str,
	provider_id: &str,
) -> sqlx::Result<Vec<String>> {
	let relay_only: Vec<String> = sqlx::query_scalar(
		"SELECT d.id FROM domain d \
		 WHERE d.smtp_provider_id = $1 AND d.organization_id = $2 AND d.deleted_at IS NULL \
		 AND NOT EXISTS (SELECT r.id FROM domain_dns_record r \
		   WHERE r.domain_id = d.id AND r.record_type_name = 'DKIM' AND r.deleted_at IS NULL)",
	)
	.bind(provider_id)
	.bind(organization_id)
	.fetch_all(&mut *conn)
	.await?;
	let at = now();
	if !relay_only.is_empty() {
		sqlx::query(
			"UPDATE domain SET deleted_at = $2, smtp_provider_id = NULL, updated_at = $2 \
			 WHERE id = ANY($1)",
		)
		.bind(&relay_only)
		.bind(at)
		.execute(&mut *conn)
		.await?;
	}

	// Remaining domains go back to Reloop delivery and need our DNS again.
	let remaining = sqlx::query(
		"UPDATE domain SET status = 'pending'::domain_status, system_verified = false, \
		 updated_at = $2 WHERE smtp_provider_id = $1 AND deleted_at IS NULL RETURNING id",
	)
	.bind(provider_id)
	.bind(at)
	.fetch_all(&mut *conn)
	.await?
	.into_iter()
	.map(|row| row.try_get::<String, _>("id"))
	.collect::<sqlx::Result<Vec<_>>>()?;

	sqlx::query("DELETE FROM smtp_provider WHERE id = $1 AND organization_id = $2")
		.bind(provider_id)
		.bind(organization_id)
		.execute(&mut *conn)
		.await?;
	Ok(remaining)
}
