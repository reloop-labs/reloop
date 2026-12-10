//! Response bodies and database rows.

use chrono::{NaiveDateTime, SecondsFormat};
use serde::Serialize;
use utoipa::ToSchema;

/// A row of the `upload` table.
#[derive(Debug, sqlx::FromRow)]
pub struct Upload {
	pub id: String,
	pub filename: String,
	pub original_name: String,
	pub mime_type: String,
	pub size: i32,
	pub path: String,
	pub user_id: String,
	pub organization_id: Option<String>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UploadResponse {
	/// Unique file identifier
	pub id: String,
	/// Stored filename
	pub filename: String,
	/// Original filename
	pub original_name: String,
	/// MIME type
	pub mime_type: String,
	/// File size in bytes
	pub size: i32,
	/// File path
	pub path: String,
	/// File URL for access
	pub url: String,
	/// User ID
	pub user_id: String,
	/// Organization the file belongs to; its members can read and delete it.
	/// Null when uploaded with no active organization.
	pub organization_id: Option<String>,
	/// Creation timestamp
	pub created_at: String,
	/// Last update timestamp
	pub updated_at: String,
}

impl UploadResponse {
	pub fn new(upload: Upload, url: String) -> Self {
		Self {
			id: upload.id,
			filename: upload.filename,
			original_name: upload.original_name,
			mime_type: upload.mime_type,
			size: upload.size,
			path: upload.path,
			url,
			user_id: upload.user_id,
			organization_id: upload.organization_id,
			created_at: iso(upload.created_at),
			updated_at: iso(upload.updated_at),
		}
	}
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MessageResponse {
	pub message: String,
}

/// `2025-12-10T12:34:56.789Z`, like JavaScript's `toISOString()`. Columns are
/// `timestamp` without time zone and hold UTC.
fn iso(at: NaiveDateTime) -> String {
	at.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true)
}
