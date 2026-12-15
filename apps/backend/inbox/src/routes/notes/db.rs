//! Every SQL query of the `notes` group (`notes.controllers.ts`).

use chrono::NaiveDateTime;
use sqlx::{PgPool, Postgres, QueryBuilder};

use super::models::NoteRow;

const COLUMNS: &str =
	r#"id, thread_id, organization_id, content, color, is_pinned, "order", created_at, updated_at"#;

/// `findMany({ where: threadId, organizationId, orderBy: [order, createdAt] })`.
pub async fn list_for_thread(
	db: &PgPool,
	organization_id: &str,
	thread_id: &str,
) -> sqlx::Result<Vec<NoteRow>> {
	sqlx::query_as(&format!(
		r#"SELECT {COLUMNS} FROM thread_note
		WHERE thread_id = $1 AND organization_id = $2
		ORDER BY "order" ASC, created_at ASC"#
	))
	.bind(thread_id)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// The `order` of every note on the thread. As in TS, not filtered by
/// organization (thread ids name their mailbox, so they do not collide).
pub async fn orders_for_thread(db: &PgPool, thread_id: &str) -> sqlx::Result<Vec<i32>> {
	sqlx::query_scalar(r#"SELECT "order" FROM thread_note WHERE thread_id = $1"#)
		.bind(thread_id)
		.fetch_all(db)
		.await
}

pub struct NewNote<'a> {
	pub id: &'a str,
	pub thread_id: &'a str,
	pub organization_id: &'a str,
	pub content: &'a str,
	pub color: &'a str,
	pub is_pinned: bool,
	pub order: i32,
}

/// `insert(threadNote).values(...).returning()`. `created_at` / `updated_at`
/// take the column default (`now()`), as drizzle left them out.
pub async fn insert(db: &PgPool, note: &NewNote<'_>) -> sqlx::Result<Option<NoteRow>> {
	sqlx::query_as(&format!(
		r#"INSERT INTO thread_note (id, thread_id, organization_id, content, color, is_pinned, "order")
		VALUES ($1, $2, $3, $4, $5, $6, $7)
		RETURNING {COLUMNS}"#
	))
	.bind(note.id)
	.bind(note.thread_id)
	.bind(note.organization_id)
	.bind(note.content)
	.bind(note.color)
	.bind(note.is_pinned)
	.bind(note.order)
	.fetch_optional(db)
	.await
}

/// `findFirst({ where: id, organizationId })`.
pub async fn find(db: &PgPool, id: &str, organization_id: &str) -> sqlx::Result<Option<NoteRow>> {
	sqlx::query_as(&format!(
		"SELECT {COLUMNS} FROM thread_note WHERE id = $1 AND organization_id = $2 LIMIT 1"
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// The fields `updateNoteController` may set.
#[derive(Debug, Default)]
pub struct NotePatch {
	pub content: Option<String>,
	pub color: Option<String>,
	pub is_pinned: Option<bool>,
	pub order: Option<i32>,
}

impl NotePatch {
	/// No field to set (see [`crate::errors::no_values_to_set`]).
	pub fn is_empty(&self) -> bool {
		self.content.is_none()
			&& self.color.is_none()
			&& self.is_pinned.is_none()
			&& self.order.is_none()
	}
}

/// `update(threadNote).set({...}).where(id).returning()`. drizzle's
/// `$onUpdate` sets `updated_at` on every update.
pub async fn update(
	db: &PgPool,
	id: &str,
	patch: NotePatch,
	updated_at: NaiveDateTime,
) -> sqlx::Result<Option<NoteRow>> {
	let mut query: QueryBuilder<Postgres> = QueryBuilder::new("UPDATE thread_note SET ");
	let mut set = query.separated(", ");
	if let Some(content) = patch.content {
		set.push("content = ").push_bind_unseparated(content);
	}
	if let Some(color) = patch.color {
		set.push("color = ").push_bind_unseparated(color);
	}
	if let Some(is_pinned) = patch.is_pinned {
		set.push("is_pinned = ").push_bind_unseparated(is_pinned);
	}
	if let Some(order) = patch.order {
		set.push(r#""order" = "#).push_bind_unseparated(order);
	}
	set.push("updated_at = ").push_bind_unseparated(updated_at);
	query
		.push(" WHERE id = ")
		.push_bind(id)
		.push(" RETURNING ")
		.push(COLUMNS);
	query.build_query_as().fetch_optional(db).await
}

/// `delete(threadNote).where(id)`.
pub async fn delete(db: &PgPool, id: &str) -> sqlx::Result<()> {
	sqlx::query("DELETE FROM thread_note WHERE id = $1")
		.bind(id)
		.execute(db)
		.await
		.map(|_| ())
}

/// The ids among `ids` that are notes of this thread and organization.
pub async fn ids_on_thread(
	db: &PgPool,
	organization_id: &str,
	thread_id: &str,
	ids: &[String],
) -> sqlx::Result<Vec<String>> {
	sqlx::query_scalar(
		"SELECT id FROM thread_note WHERE thread_id = $1 AND organization_id = $2 AND id = ANY($3)",
	)
	.bind(thread_id)
	.bind(organization_id)
	.bind(ids)
	.fetch_all(db)
	.await
}

/// `update(threadNote).set({ order }).where(id)` (plus `$onUpdate`).
pub async fn set_order(
	db: &PgPool,
	id: &str,
	order: i32,
	updated_at: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(r#"UPDATE thread_note SET "order" = $1, updated_at = $2 WHERE id = $3"#)
		.bind(order)
		.bind(updated_at)
		.bind(id)
		.execute(db)
		.await
		.map(|_| ())
}

#[cfg(test)]
mod tests {
	//! Opt-in database tests (`INBOX_DB_TESTS=1`, local stack).
	use super::*;
	use crate::models::now_millis;

	async fn pool() -> Option<PgPool> {
		if std::env::var("INBOX_DB_TESTS").as_deref() != Ok("1") {
			return None;
		}
		let url = std::env::var("PG_URL")
			.unwrap_or_else(|_| "postgresql://reloop:reloop123@localhost:5432/reloop".into());
		Some(PgPool::connect(&url).await.expect("connect"))
	}

	#[test]
	fn a_patch_without_fields_is_empty() {
		let empty = NotePatch {
			content: None,
			color: None,
			is_pinned: None,
			order: None,
		};
		assert!(empty.is_empty());
		assert!(
			!NotePatch {
				order: Some(0),
				..empty
			}
			.is_empty()
		);
	}

	#[tokio::test]
	async fn note_insert_update_reorder_delete_round_trip() {
		let Some(db) = pool().await else { return };
		let org: Option<String> = sqlx::query_scalar("SELECT id FROM organization LIMIT 1")
			.fetch_optional(&db)
			.await
			.unwrap();
		let Some(org) = org else { return };
		let thread = format!("thr_test_{}", cuid2::create_id());
		let ids = [
			format!("note_{}", cuid2::create_id()),
			format!("note_{}", cuid2::create_id()),
		];
		for (order, id) in ids.iter().enumerate() {
			insert(
				&db,
				&NewNote {
					id,
					thread_id: &thread,
					organization_id: &org,
					content: "hello",
					color: "default",
					is_pinned: false,
					order: order as i32,
				},
			)
			.await
			.unwrap()
			.unwrap();
		}
		let (db2, org2, thread2, ids2) = (db.clone(), org.clone(), thread.clone(), ids.clone());
		let result = async move {
			let (db, org, thread, ids) = (db2, org2, thread2, ids2);
			assert_eq!(orders_for_thread(&db, &thread).await.unwrap().len(), 2);
			let updated = update(
				&db,
				&ids[0],
				NotePatch {
					content: Some("edited".into()),
					order: Some(5),
					..NotePatch::default()
				},
				now_millis(),
			)
			.await
			.unwrap()
			.unwrap();
			assert_eq!((updated.content.as_str(), updated.order), ("edited", 5));
			let known = ids_on_thread(&db, &org, &thread, &[ids[1].clone(), "note_x".into()])
				.await
				.unwrap();
			assert_eq!(known, [ids[1].clone()]);
			set_order(&db, &ids[1], 9, now_millis()).await.unwrap();
			let listed = list_for_thread(&db, &org, &thread).await.unwrap();
			assert_eq!(
				listed.iter().map(|n| n.id.clone()).collect::<Vec<_>>(),
				[ids[0].clone(), ids[1].clone()]
			);
			assert!(find(&db, &ids[0], "org_other").await.unwrap().is_none());
		};
		let outcome = tokio::spawn(result).await;
		for id in &ids {
			delete(&db, id).await.unwrap();
		}
		outcome.unwrap();
		assert!(
			list_for_thread(&db, &org, &thread)
				.await
				.unwrap()
				.is_empty()
		);
	}
}
