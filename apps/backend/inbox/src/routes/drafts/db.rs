//! Every SQL query of the `drafts` group (`drafts.controllers.ts`).

use chrono::NaiveDateTime;
use serde_json::Value;
use sqlx::{PgPool, Postgres, QueryBuilder};

use super::models::{DraftKind, DraftRow};

const COLUMNS: &str = "id, organization_id, mailbox_id, kind::text AS kind, thread_id, \
	in_reply_to_message_id, \"to\", cc, bcc, subject, html, text, attachments, created_at, updated_at";

/// `listDraftsController`: the organization's drafts, newest change first.
/// Filters apply when non-empty (JS truthiness).
pub async fn list(
	db: &PgPool,
	organization_id: &str,
	mailbox_id: Option<&str>,
	thread_id: Option<&str>,
	kind: Option<DraftKind>,
) -> sqlx::Result<Vec<DraftRow>> {
	let mut query: QueryBuilder<Postgres> = QueryBuilder::new(format!(
		"SELECT {COLUMNS} FROM compose_draft WHERE organization_id = "
	));
	query.push_bind(organization_id);
	if let Some(mailbox_id) = mailbox_id.filter(|m| !m.is_empty()) {
		query.push(" AND mailbox_id = ").push_bind(mailbox_id);
	}
	if let Some(thread_id) = thread_id.filter(|t| !t.is_empty()) {
		query.push(" AND thread_id = ").push_bind(thread_id);
	}
	if let Some(kind) = kind {
		query
			.push(" AND kind = ")
			.push_bind(kind.as_str())
			.push("::compose_draft_kind");
	}
	query.push(" ORDER BY updated_at DESC");
	query.build_query_as().fetch_all(db).await
}

/// `findFirst({ where: id, organizationId })`.
pub async fn find(db: &PgPool, id: &str, organization_id: &str) -> sqlx::Result<Option<DraftRow>> {
	sqlx::query_as(&format!(
		"SELECT {COLUMNS} FROM compose_draft WHERE id = $1 AND organization_id = $2 LIMIT 1"
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

pub struct NewDraft<'a> {
	pub id: &'a str,
	pub organization_id: &'a str,
	pub mailbox_id: &'a str,
	pub kind: DraftKind,
	pub thread_id: Option<&'a str>,
	pub in_reply_to_message_id: Option<&'a str>,
	pub to: Value,
	pub cc: Value,
	pub bcc: Value,
	pub subject: &'a str,
	pub html: &'a str,
	pub text: &'a str,
	pub attachments: Value,
}

/// `insert(composeDraft).values(...).returning()`. `created_at` /
/// `updated_at` take the column default (`now()`).
pub async fn insert(db: &PgPool, draft: NewDraft<'_>) -> sqlx::Result<Option<DraftRow>> {
	sqlx::query_as(&format!(
		"INSERT INTO compose_draft (id, organization_id, mailbox_id, kind, thread_id, \
		in_reply_to_message_id, \"to\", cc, bcc, subject, html, text, attachments)
		VALUES ($1, $2, $3, $4::compose_draft_kind, $5, $6, $7, $8, $9, $10, $11, $12, $13)
		RETURNING {COLUMNS}"
	))
	.bind(draft.id)
	.bind(draft.organization_id)
	.bind(draft.mailbox_id)
	.bind(draft.kind.as_str())
	.bind(draft.thread_id)
	.bind(draft.in_reply_to_message_id)
	.bind(draft.to)
	.bind(draft.cc)
	.bind(draft.bcc)
	.bind(draft.subject)
	.bind(draft.html)
	.bind(draft.text)
	.bind(draft.attachments)
	.fetch_optional(db)
	.await
}

/// The fields `updateDraftController` may set (`None`: unchanged).
#[derive(Debug, Default)]
pub struct DraftPatch {
	pub mailbox_id: Option<String>,
	pub kind: Option<DraftKind>,
	pub thread_id: Option<Option<String>>,
	pub in_reply_to_message_id: Option<Option<String>>,
	pub to: Option<Value>,
	pub cc: Option<Value>,
	pub bcc: Option<Value>,
	pub subject: Option<String>,
	pub html: Option<String>,
	pub text: Option<String>,
	pub attachments: Option<Value>,
}

impl DraftPatch {
	/// No field to set (see [`crate::errors::no_values_to_set`]).
	pub fn is_empty(&self) -> bool {
		self.mailbox_id.is_none()
			&& self.kind.is_none()
			&& self.thread_id.is_none()
			&& self.in_reply_to_message_id.is_none()
			&& self.to.is_none()
			&& self.cc.is_none()
			&& self.bcc.is_none()
			&& self.subject.is_none()
			&& self.html.is_none()
			&& self.text.is_none()
			&& self.attachments.is_none()
	}
}

/// `update(composeDraft).set({...}).where(id).returning()`, plus drizzle's
/// `$onUpdate` on `updated_at`.
pub async fn update(
	db: &PgPool,
	id: &str,
	patch: DraftPatch,
	updated_at: NaiveDateTime,
) -> sqlx::Result<Option<DraftRow>> {
	let mut query: QueryBuilder<Postgres> = QueryBuilder::new("UPDATE compose_draft SET ");
	let mut set = query.separated(", ");
	if let Some(value) = patch.mailbox_id {
		set.push("mailbox_id = ").push_bind_unseparated(value);
	}
	if let Some(kind) = patch.kind {
		set.push("kind = ")
			.push_bind_unseparated(kind.as_str())
			.push_unseparated("::compose_draft_kind");
	}
	if let Some(value) = patch.thread_id {
		set.push("thread_id = ").push_bind_unseparated(value);
	}
	if let Some(value) = patch.in_reply_to_message_id {
		set.push("in_reply_to_message_id = ")
			.push_bind_unseparated(value);
	}
	if let Some(value) = patch.to {
		set.push("\"to\" = ").push_bind_unseparated(value);
	}
	if let Some(value) = patch.cc {
		set.push("cc = ").push_bind_unseparated(value);
	}
	if let Some(value) = patch.bcc {
		set.push("bcc = ").push_bind_unseparated(value);
	}
	if let Some(value) = patch.subject {
		set.push("subject = ").push_bind_unseparated(value);
	}
	if let Some(value) = patch.html {
		set.push("html = ").push_bind_unseparated(value);
	}
	if let Some(value) = patch.text {
		set.push("text = ").push_bind_unseparated(value);
	}
	if let Some(value) = patch.attachments {
		set.push("attachments = ").push_bind_unseparated(value);
	}
	set.push("updated_at = ").push_bind_unseparated(updated_at);
	query
		.push(" WHERE id = ")
		.push_bind(id)
		.push(" RETURNING ")
		.push(COLUMNS);
	query.build_query_as().fetch_optional(db).await
}

/// `delete(composeDraft).where(id)`.
pub async fn delete(db: &PgPool, id: &str) -> sqlx::Result<()> {
	sqlx::query("DELETE FROM compose_draft WHERE id = $1")
		.bind(id)
		.execute(db)
		.await
		.map(|_| ())
}

#[cfg(test)]
mod tests {
	//! Opt-in database tests (`INBOX_DB_TESTS=1`, local stack).
	use serde_json::json;

	use super::*;
	use crate::models::now_millis;

	#[test]
	fn a_patch_without_fields_is_empty() {
		let empty = DraftPatch {
			mailbox_id: None,
			kind: None,
			thread_id: None,
			in_reply_to_message_id: None,
			to: None,
			cc: None,
			bcc: None,
			subject: None,
			html: None,
			text: None,
			attachments: None,
		};
		assert!(empty.is_empty());
		// `threadId: null` is a value to set.
		assert!(
			!DraftPatch {
				thread_id: Some(None),
				..empty
			}
			.is_empty()
		);
	}

	async fn pool() -> Option<PgPool> {
		if std::env::var("INBOX_DB_TESTS").as_deref() != Ok("1") {
			return None;
		}
		let url = std::env::var("PG_URL")
			.unwrap_or_else(|_| "postgresql://reloop:reloop123@localhost:5432/reloop".into());
		Some(PgPool::connect(&url).await.expect("connect"))
	}

	#[tokio::test]
	async fn draft_insert_list_update_delete_round_trip() {
		let Some(db) = pool().await else { return };
		let row: Option<(String, String)> =
			sqlx::query_as("SELECT organization_id, id FROM mailbox LIMIT 1")
				.fetch_optional(&db)
				.await
				.unwrap();
		let Some((org, mailbox)) = row else { return };
		use crate::mailstore::access::mailbox_exists;
		assert!(mailbox_exists(&db, &mailbox, &org).await.unwrap());
		assert!(!mailbox_exists(&db, &mailbox, "org_other").await.unwrap());
		let id = format!("cdrft_{}", cuid2::create_id());
		let thread = format!("thr_test_{}", cuid2::create_id());
		insert(
			&db,
			NewDraft {
				id: &id,
				organization_id: &org,
				mailbox_id: &mailbox,
				kind: DraftKind::Reply,
				thread_id: Some(&thread),
				in_reply_to_message_id: None,
				to: json!(["a@example.com"]),
				cc: json!([]),
				bcc: json!([]),
				subject: "Hi",
				html: "",
				text: "",
				attachments: json!([{"filename": "a.pdf"}]),
			},
		)
		.await
		.unwrap()
		.unwrap();
		let check = {
			let (db, org, mailbox, id, thread) = (
				db.clone(),
				org.clone(),
				mailbox.clone(),
				id.clone(),
				thread.clone(),
			);
			async move {
				let listed = list(
					&db,
					&org,
					Some(&mailbox),
					Some(&thread),
					Some(DraftKind::Reply),
				)
				.await
				.unwrap();
				assert_eq!(listed.len(), 1);
				assert_eq!(listed[0].kind, "reply");
				assert!(
					list(&db, &org, None, Some(&thread), Some(DraftKind::Forward))
						.await
						.unwrap()
						.is_empty()
				);
				let updated = update(
					&db,
					&id,
					DraftPatch {
						kind: Some(DraftKind::ReplyAll),
						thread_id: Some(None),
						subject: Some("Re: Hi".into()),
						..DraftPatch::default()
					},
					now_millis(),
				)
				.await
				.unwrap()
				.unwrap();
				assert_eq!(updated.kind, "reply_all");
				assert_eq!(updated.thread_id, None);
				assert_eq!(updated.subject, "Re: Hi");
				assert_eq!(updated.to, json!(["a@example.com"]));
				assert!(find(&db, &id, "org_other").await.unwrap().is_none());
			}
		};
		let outcome = tokio::spawn(check).await;
		delete(&db, &id).await.unwrap();
		outcome.unwrap();
		assert!(find(&db, &id, &org).await.unwrap().is_none());
	}
}
