//! Every SQL query of the mailbox routes (the TS controllers' drizzle calls).

use chrono::NaiveDateTime;
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};

/// `db.query.domain.findFirst` columns of create-mailbox.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DomainRow {
	pub domain: String,
	pub is_sending_email_enabled: bool,
	pub is_receiving_email_enabled: bool,
}

/// A `mailbox` row as the mailbox routes read it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MailboxRecord {
	pub id: String,
	pub email: String,
	pub quota: String,
	pub status: String,
	pub display_name: Option<String>,
	pub domain_id: String,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

const MAILBOX_COLUMNS: &str =
	"id, email, quota, status::text AS status, display_name, domain_id, created_at, updated_at";

/// The organization's live domain.
pub async fn find_domain(
	db: &PgPool,
	domain_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<DomainRow>> {
	sqlx::query_as(
		"SELECT domain, is_sending_email_enabled, is_receiving_email_enabled FROM domain \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1",
	)
	.bind(domain_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Whether any mailbox (any organization) has this exact address.
pub async fn email_taken(db: &PgPool, email: &str) -> sqlx::Result<bool> {
	let found: Option<String> =
		sqlx::query_scalar("SELECT id FROM mailbox WHERE email = $1 LIMIT 1")
			.bind(email)
			.fetch_optional(db)
			.await?;
	Ok(found.is_some())
}

/// Inserts a mailbox; `status`, `created_at` and `updated_at` take their
/// column defaults, as drizzle left them out.
pub async fn insert_mailbox(
	conn: &mut PgConnection,
	organization_id: &str,
	domain_id: &str,
	email: &str,
	quota: &str,
	display_name: Option<&str>,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"INSERT INTO mailbox (id, organization_id, domain_id, email, quota, display_name) \
		 VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
	)
	.bind(format!("mbx_{}", cuid2::create_id()))
	.bind(organization_id)
	.bind(domain_id)
	.bind(email)
	.bind(quota)
	.bind(display_name)
	.fetch_optional(conn)
	.await
}

/// The organization's mailbox by id.
pub async fn find_mailbox(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<MailboxRecord>> {
	sqlx::query_as(&format!(
		"SELECT {MAILBOX_COLUMNS} FROM mailbox WHERE id = $1 AND organization_id = $2 LIMIT 1"
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// The organization's mailboxes (only `mailbox_ids` when given), newest first.
pub async fn list_mailboxes(
	db: &PgPool,
	organization_id: &str,
	mailbox_ids: Option<&[String]>,
) -> sqlx::Result<Vec<MailboxRecord>> {
	match mailbox_ids {
		Some(ids) => {
			sqlx::query_as(&format!(
				"SELECT {MAILBOX_COLUMNS} FROM mailbox \
				 WHERE organization_id = $1 AND id = ANY($2) ORDER BY created_at DESC"
			))
			.bind(organization_id)
			.bind(ids)
			.fetch_all(db)
			.await
		}
		None => {
			sqlx::query_as(&format!(
				"SELECT {MAILBOX_COLUMNS} FROM mailbox WHERE organization_id = $1 ORDER BY created_at DESC"
			))
			.bind(organization_id)
			.fetch_all(db)
			.await
		}
	}
}

/// The fields `PATCH /v1/mailboxes/{id}` sets (`None` = unchanged).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailboxUpdate {
	pub display_name: Option<String>,
	pub status: Option<String>,
	pub quota: Option<String>,
}

/// `UPDATE mailbox SET ...`, plus `updated_at` (drizzle's `$onUpdate`).
pub async fn update_mailbox(
	conn: &mut PgConnection,
	id: &str,
	update: &MailboxUpdate,
	updated_at: NaiveDateTime,
) -> sqlx::Result<()> {
	let mut query: QueryBuilder<Postgres> = QueryBuilder::new("UPDATE mailbox SET ");
	let mut set = query.separated(", ");
	if let Some(display_name) = &update.display_name {
		set.push("display_name = ")
			.push_bind_unseparated(display_name);
	}
	if let Some(status) = &update.status {
		set.push("status = ")
			.push_bind_unseparated(status)
			.push_unseparated("::mailbox_status");
	}
	if let Some(quota) = &update.quota {
		set.push("quota = ").push_bind_unseparated(quota);
	}
	set.push("updated_at = ").push_bind_unseparated(updated_at);
	query.push(" WHERE id = ").push_bind(id);
	query.build().execute(conn).await.map(|_| ())
}

pub async fn delete_mailbox(db: &PgPool, id: &str) -> sqlx::Result<()> {
	sqlx::query("DELETE FROM mailbox WHERE id = $1")
		.bind(id)
		.execute(db)
		.await
		.map(|_| ())
}

/// `inbox_mailbox_selection` for the user in the organization:
/// `(mailbox_id, folder)`.
pub async fn find_selection(
	db: &PgPool,
	user_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<(String, String)>> {
	sqlx::query_as(
		"SELECT mailbox_id, folder FROM inbox_mailbox_selection \
		 WHERE user_id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(user_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Whether the mailbox exists in the organization.
pub async fn mailbox_in_organization(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<bool> {
	let found: Option<String> =
		sqlx::query_scalar("SELECT id FROM mailbox WHERE id = $1 AND organization_id = $2 LIMIT 1")
			.bind(id)
			.bind(organization_id)
			.fetch_optional(db)
			.await?;
	Ok(found.is_some())
}

pub async fn delete_selection(
	db: &PgPool,
	user_id: &str,
	organization_id: &str,
) -> sqlx::Result<()> {
	sqlx::query("DELETE FROM inbox_mailbox_selection WHERE user_id = $1 AND organization_id = $2")
		.bind(user_id)
		.bind(organization_id)
		.execute(db)
		.await
		.map(|_| ())
}

/// Insert, or on `(user_id, organization_id)` update mailbox, folder and
/// `updated_at`.
pub async fn upsert_selection(
	db: &PgPool,
	user_id: &str,
	organization_id: &str,
	mailbox_id: &str,
	folder: &str,
	updated_at: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"INSERT INTO inbox_mailbox_selection (user_id, organization_id, mailbox_id, folder) \
		 VALUES ($1, $2, $3, $4) \
		 ON CONFLICT (user_id, organization_id) \
		 DO UPDATE SET mailbox_id = $3, folder = $4, updated_at = $5",
	)
	.bind(user_id)
	.bind(organization_id)
	.bind(mailbox_id)
	.bind(folder)
	.bind(updated_at)
	.execute(db)
	.await
	.map(|_| ())
}
