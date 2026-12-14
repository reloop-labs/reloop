//! The preference center's SQL. Every query is scoped to the token's
//! organization.

use chrono::NaiveDateTime;
use serde::Serialize;
use sqlx::PgPool;

/// Millisecond-precision UTC now, like `new Date()` in the TS.
pub fn now() -> NaiveDateTime {
	let ms = chrono::Utc::now().timestamp_millis();
	chrono::DateTime::from_timestamp_millis(ms)
		.unwrap_or_default()
		.naive_utc()
}

#[derive(Debug, sqlx::FromRow)]
pub struct ContactRow {
	pub id: String,
	pub email: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	pub status: String,
}

const CONTACT_COLUMNS: &str = "id, email, first_name, last_name, status::text AS status";

pub async fn contact_by_id(
	db: &PgPool,
	organization_id: &str,
	contact_id: &str,
) -> sqlx::Result<Option<ContactRow>> {
	sqlx::query_as(&format!(
		"SELECT {CONTACT_COLUMNS} FROM contact \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1"
	))
	.bind(contact_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Exact match on the stored address, as the TS (`eq(email, lower(input))`).
pub async fn contact_by_email(
	db: &PgPool,
	organization_id: &str,
	email: &str,
) -> sqlx::Result<Option<ContactRow>> {
	sqlx::query_as(&format!(
		"SELECT {CONTACT_COLUMNS} FROM contact \
		 WHERE email = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1"
	))
	.bind(email)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// What the preference pages show of the sender.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct OrganizationView {
	pub name: String,
	pub logo: Option<String>,
}

pub async fn organization(
	db: &PgPool,
	organization_id: &str,
) -> sqlx::Result<Option<OrganizationView>> {
	sqlx::query_as("SELECT name, logo FROM organization WHERE id = $1 LIMIT 1")
		.bind(organization_id)
		.fetch_optional(db)
		.await
}

/// A public channel and this contact's enrollment (`none` if never touched).
#[derive(Debug, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ChannelPreference {
	pub id: String,
	pub name: String,
	pub description: Option<String>,
	pub default_subscription: String,
	pub status: String,
}

pub async fn public_channels(
	db: &PgPool,
	organization_id: &str,
	contact_id: &str,
) -> sqlx::Result<Vec<ChannelPreference>> {
	sqlx::query_as(
		"SELECT ch.id, ch.name, ch.description, ch.default_subscription::text AS default_subscription, \
		        COALESCE(cs.status::text, 'none') AS status \
		 FROM channel ch \
		 LEFT JOIN channel_subscription cs \
		   ON cs.channel_id = ch.id AND cs.contact_id = $2 \
		  AND cs.organization_id = $1 AND cs.deleted_at IS NULL \
		 WHERE ch.organization_id = $1 AND ch.visibility = 'public' AND ch.deleted_at IS NULL \
		 ORDER BY ch.created_at, ch.id",
	)
	.bind(organization_id)
	.bind(contact_id)
	.fetch_all(db)
	.await
}

pub async fn public_channel_exists(
	db: &PgPool,
	organization_id: &str,
	channel_id: &str,
) -> sqlx::Result<bool> {
	let row: Option<i32> = sqlx::query_scalar(
		"SELECT 1 FROM channel WHERE id = $1 AND organization_id = $2 \
		 AND visibility = 'public' AND deleted_at IS NULL LIMIT 1",
	)
	.bind(channel_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await?;
	Ok(row.is_some())
}

/// Upserts the enrollment (restoring a soft-deleted one). Only for a live
/// contact of the organization; returns false when there is none.
pub async fn set_enrollment(
	db: &PgPool,
	organization_id: &str,
	contact_id: &str,
	channel_id: &str,
	status: &str,
) -> sqlx::Result<bool> {
	let now = now();
	let result = sqlx::query(
		"INSERT INTO channel_subscription \
		   (id, contact_id, channel_id, organization_id, status, created_at, updated_at) \
		 SELECT $1, c.id, $3, $4, $5::enrollment_status, $6, $6 FROM contact c \
		 WHERE c.id = $2 AND c.organization_id = $4 AND c.deleted_at IS NULL \
		 ON CONFLICT (contact_id, channel_id) DO UPDATE \
		   SET status = EXCLUDED.status, deleted_at = NULL, updated_at = EXCLUDED.updated_at",
	)
	.bind(format!("sub_{}", cuid2::create_id()))
	.bind(contact_id)
	.bind(channel_id)
	.bind(organization_id)
	.bind(status)
	.bind(now)
	.execute(db)
	.await?;
	Ok(result.rows_affected() > 0)
}

/// `subscribed` → `unsubscribed` only; `None` when the contact is unknown,
/// `Some(None)` when it exists but was not subscribed (a block is never
/// downgraded), `Some(Some(row))` when this call changed it.
pub async fn unsubscribe_main(
	db: &PgPool,
	organization_id: &str,
	contact_id: &str,
) -> sqlx::Result<Option<Option<ContactRow>>> {
	let changed: Option<ContactRow> = sqlx::query_as(&format!(
		"UPDATE contact SET status = 'unsubscribed', updated_at = $3 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL AND status = 'subscribed' \
		 RETURNING {CONTACT_COLUMNS}"
	))
	.bind(contact_id)
	.bind(organization_id)
	.bind(now())
	.fetch_optional(db)
	.await?;
	if changed.is_some() {
		return Ok(Some(changed));
	}
	let exists: Option<i32> = sqlx::query_scalar(
		"SELECT 1 FROM contact WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1",
	)
	.bind(contact_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await?;
	Ok(exists.map(|_| None))
}

/// Unenrolls every live channel subscription; returns how many.
pub async fn unenroll_all(
	db: &PgPool,
	organization_id: &str,
	contact_id: &str,
) -> sqlx::Result<u64> {
	let result = sqlx::query(
		"UPDATE channel_subscription SET status = 'unenrolled', updated_at = $3 \
		 WHERE contact_id = $1 AND organization_id = $2 AND deleted_at IS NULL",
	)
	.bind(contact_id)
	.bind(organization_id)
	.bind(now())
	.execute(db)
	.await?;
	Ok(result.rows_affected())
}
