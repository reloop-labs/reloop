//! Every query on the `upload` table. Timestamps are stored as UTC with
//! millisecond precision, matching what the Bun service wrote.

use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::PgPool;

use crate::models::Upload;

pub struct NewUpload<'a> {
	pub filename: &'a str,
	pub original_name: &'a str,
	pub mime_type: &'a str,
	pub size: i32,
	pub path: &'a str,
	pub user_id: &'a str,
	pub organization_id: Option<&'a str>,
}

/// A live file's ownership, storage key and type.
#[derive(sqlx::FromRow)]
pub struct LiveFile {
	pub user_id: String,
	pub organization_id: Option<String>,
	pub path: String,
	pub mime_type: String,
}

impl LiveFile {
	pub fn owner(&self) -> crate::access::FileOwner<'_> {
		crate::access::FileOwner {
			user_id: &self.user_id,
			organization_id: self.organization_id.as_deref(),
		}
	}
}

/// `packages/db/migrations/0052_upload_organization.sql`, applied at startup
/// too so the service works before the `migrate` step has run. Idempotent.
const ORGANIZATION_MIGRATION: &str =
	include_str!("../../../../packages/db/migrations/0052_upload_organization.sql");

pub async fn ensure_schema(db: &PgPool) -> sqlx::Result<()> {
	for statement in ORGANIZATION_MIGRATION.split("--> statement-breakpoint") {
		let statement = statement.trim();
		if !statement.is_empty() {
			sqlx::raw_sql(statement).execute(db).await?;
		}
	}
	Ok(())
}

fn now_millis() -> NaiveDateTime {
	let now = Utc::now();
	DateTime::from_timestamp_millis(now.timestamp_millis())
		.unwrap_or(now)
		.naive_utc()
}

pub async fn insert(db: &PgPool, new: NewUpload<'_>) -> sqlx::Result<Upload> {
	let now = now_millis();
	sqlx::query_as(
		"INSERT INTO upload (id, filename, original_name, mime_type, size, path, user_id, organization_id, created_at, updated_at) \
		 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9) \
		 RETURNING id, filename, original_name, mime_type, size, path, user_id, organization_id, created_at, updated_at",
	)
	.bind(format!("up_{}", cuid2::create_id()))
	.bind(new.filename)
	.bind(new.original_name)
	.bind(new.mime_type)
	.bind(new.size)
	.bind(new.path)
	.bind(new.user_id)
	.bind(new.organization_id)
	.bind(now)
	.fetch_one(db)
	.await
}

const LIVE_FILE_COLUMNS: &str = "user_id, organization_id, path, mime_type";

pub async fn find_live_by_id(db: &PgPool, id: &str) -> sqlx::Result<Option<LiveFile>> {
	sqlx::query_as(&format!(
		"SELECT {LIVE_FILE_COLUMNS} FROM upload WHERE id = $1 AND deleted_at IS NULL LIMIT 1"
	))
	.bind(id)
	.fetch_optional(db)
	.await
}

pub async fn find_live_by_path(db: &PgPool, key: &str) -> sqlx::Result<Option<LiveFile>> {
	sqlx::query_as(&format!(
		"SELECT {LIVE_FILE_COLUMNS} FROM upload WHERE path = $1 AND deleted_at IS NULL LIMIT 1"
	))
	.bind(key)
	.fetch_optional(db)
	.await
}

pub async fn soft_delete(db: &PgPool, id: &str) -> sqlx::Result<()> {
	sqlx::query("UPDATE upload SET deleted_at = $2, updated_at = $2 WHERE id = $1")
		.bind(id)
		.bind(now_millis())
		.execute(db)
		.await?;
	Ok(())
}
