//! Queries more than one route module needs. Queries used by a single
//! module live next to it (`routes/<module>/db.rs`).
//!
//! Every query names the organization in its `WHERE`: an id alone never
//! reaches another organization's row. Emails are compared in their stored,
//! normalized form (`email_address::normalize`), which uses the
//! `contact_idx_org_email` index.

use sqlx::PgExecutor;

use crate::models::{CONTACT_COLUMNS, ContactRow};

/// A live (not deleted) contact of the organization.
pub async fn find_contact<'c>(
	db: impl PgExecutor<'c>,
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

/// The organization's rows for one normalized address: at most one live
/// row and one tombstone (`unique(email, organization_id)` allows only one
/// row in total once emails are normalized; two while legacy case variants
/// remain).
pub async fn find_contacts_by_email<'c>(
	db: impl PgExecutor<'c>,
	organization_id: &str,
	normalized_email: &str,
) -> sqlx::Result<Vec<ContactRow>> {
	sqlx::query_as(&format!(
		"SELECT {CONTACT_COLUMNS} FROM contact WHERE email = $1 AND organization_id = $2 LIMIT 2"
	))
	.bind(normalized_email)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// Whether the organization still exists (contacts are created by system
/// paths, such as the Kumo subscriber, for organizations named in rows).
pub async fn organization_exists<'c>(
	db: impl PgExecutor<'c>,
	organization_id: &str,
) -> sqlx::Result<bool> {
	sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM organization WHERE id = $1)")
		.bind(organization_id)
		.fetch_one(db)
		.await
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The column list matches the `contact` table and decodes into
	/// [`ContactRow`] (enums included). Skipped without a local Postgres.
	#[tokio::test]
	async fn contact_columns_decode_against_the_schema() {
		let url = reloop_service::config::env_or(
			"PG_URL",
			"postgresql://reloop:reloop123@localhost:5432/reloop",
		);
		let Ok(db) = reloop_service::db::connect_lazy(&url) else {
			return;
		};
		if reloop_service::db::ping(&db).await.is_err() {
			eprintln!("skipping: local Postgres not reachable");
			return;
		}
		// Typed against the real table; no row needs to exist.
		let rows: Vec<ContactRow> =
			sqlx::query_as(&format!("SELECT {CONTACT_COLUMNS} FROM contact LIMIT 1"))
				.fetch_all(&db)
				.await
				.unwrap();
		assert!(rows.len() <= 1);
		assert!(
			find_contact(&db, "org_missing", "con_missing")
				.await
				.unwrap()
				.is_none()
		);
		assert!(
			find_contacts_by_email(&db, "org_missing", "a@b.c")
				.await
				.unwrap()
				.is_empty()
		);
		assert!(!organization_exists(&db, "org_missing").await.unwrap());
	}
}
