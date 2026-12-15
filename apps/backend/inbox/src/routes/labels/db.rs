//! Every SQL query of the label routes (`labels.controllers.ts`).

use chrono::NaiveDateTime;
use sqlx::PgPool;

/// An `email_label` row.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct LabelRow {
	pub id: String,
	pub mailbox_id: String,
	pub organization_id: String,
	pub name: String,
	pub color: String,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

const COLUMNS: &str = "id, mailbox_id, organization_id, name, color, created_at, updated_at";

/// The organization's labels (of one mailbox when given), by name.
pub async fn list_labels(
	db: &PgPool,
	organization_id: &str,
	mailbox_id: Option<&str>,
) -> sqlx::Result<Vec<LabelRow>> {
	match mailbox_id {
		Some(mailbox_id) => {
			sqlx::query_as(&format!(
				"SELECT {COLUMNS} FROM email_label \
				 WHERE organization_id = $1 AND mailbox_id = $2 ORDER BY name ASC"
			))
			.bind(organization_id)
			.bind(mailbox_id)
			.fetch_all(db)
			.await
		}
		None => {
			sqlx::query_as(&format!(
				"SELECT {COLUMNS} FROM email_label WHERE organization_id = $1 ORDER BY name ASC"
			))
			.bind(organization_id)
			.fetch_all(db)
			.await
		}
	}
}

/// The organization's label by id.
pub async fn find_label(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<LabelRow>> {
	sqlx::query_as(&format!(
		"SELECT {COLUMNS} FROM email_label WHERE id = $1 AND organization_id = $2 LIMIT 1"
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Inserts a label; the timestamps take their column defaults.
pub async fn insert_label(
	db: &PgPool,
	mailbox_id: &str,
	organization_id: &str,
	name: &str,
	color: &str,
) -> sqlx::Result<Option<LabelRow>> {
	sqlx::query_as(&format!(
		"INSERT INTO email_label (id, mailbox_id, organization_id, name, color) \
		 VALUES ($1, $2, $3, $4, $5) RETURNING {COLUMNS}"
	))
	.bind(format!("lbl_{}", cuid2::create_id()))
	.bind(mailbox_id)
	.bind(organization_id)
	.bind(name)
	.bind(color)
	.fetch_optional(db)
	.await
}

/// Sets the given fields and `updated_at` (drizzle's `$onUpdate` adds it
/// even when nothing else changes).
pub async fn update_label(
	db: &PgPool,
	id: &str,
	name: Option<&str>,
	color: Option<&str>,
	updated_at: NaiveDateTime,
) -> sqlx::Result<Option<LabelRow>> {
	sqlx::query_as(&format!(
		"UPDATE email_label SET \
		 name = CASE WHEN $2 THEN $3 ELSE name END, \
		 color = CASE WHEN $4 THEN $5 ELSE color END, \
		 updated_at = $6 \
		 WHERE id = $1 RETURNING {COLUMNS}"
	))
	.bind(id)
	.bind(name.is_some())
	.bind(name)
	.bind(color.is_some())
	.bind(color)
	.bind(updated_at)
	.fetch_optional(db)
	.await
}

pub async fn delete_label(db: &PgPool, id: &str) -> sqlx::Result<()> {
	sqlx::query("DELETE FROM email_label WHERE id = $1")
		.bind(id)
		.execute(db)
		.await
		.map(|_| ())
}

/// The organization's labels with these ids, in no particular order (the
/// TS `findMany` had no `orderBy`).
pub async fn labels_by_ids(
	db: &PgPool,
	organization_id: &str,
	ids: &[String],
) -> sqlx::Result<Vec<LabelRow>> {
	sqlx::query_as(&format!(
		"SELECT {COLUMNS} FROM email_label WHERE organization_id = $1 AND id = ANY($2)"
	))
	.bind(organization_id)
	.bind(ids)
	.fetch_all(db)
	.await
}
