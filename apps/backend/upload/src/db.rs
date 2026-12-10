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
		"INSERT INTO upload (id, filename, original_name, mime_type, size, path, user_id, created_at, updated_at) \
		 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8) \
		 RETURNING id, filename, original_name, mime_type, size, path, user_id, created_at, updated_at",
	)
	.bind(format!("up_{}", cuid2::create_id()))
	.bind(new.filename)
	.bind(new.original_name)
	.bind(new.mime_type)
	.bind(new.size)
	.bind(new.path)
	.bind(new.user_id)
	.bind(now)
	.fetch_one(db)
	.await
}

/// `(user_id, path)` of a file that has not been deleted.
pub async fn find_live_owner_and_path(
	db: &PgPool,
	id: &str,
) -> sqlx::Result<Option<(String, String)>> {
	sqlx::query_as("SELECT user_id, path FROM upload WHERE id = $1 AND deleted_at IS NULL LIMIT 1")
		.bind(id)
		.fetch_optional(db)
		.await
}

/// `(path, mime_type)` of a live file by storage key, optionally limited to
/// one owner.
pub async fn find_live_by_path(
	db: &PgPool,
	key: &str,
	user_id: Option<&str>,
) -> sqlx::Result<Option<(String, String)>> {
	sqlx::query_as(
		"SELECT path, mime_type FROM upload \
		 WHERE path = $1 AND ($2::text IS NULL OR user_id = $2) AND deleted_at IS NULL LIMIT 1",
	)
	.bind(key)
	.bind(user_id)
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
