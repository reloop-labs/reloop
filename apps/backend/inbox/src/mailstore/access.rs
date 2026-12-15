//! `access.ts`: every mail read or write starts here. The mailbox named by an
//! id must belong to the caller's organization (and the API key's scope)
//! before its address is handed to Dovecot. A mailbox that does not match is
//! reported as not found (`None`); one outside the key's scope is a 403.

use reloop_service::{ApiError, ApiResult};
use sqlx::PgPool;

use super::ids::{parse_message_id, parse_thread_id};
use crate::scope::{MailboxScope, assert_mailbox_allowed};

/// `MailboxRow`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct MailboxRow {
	pub id: String,
	pub email: String,
	pub organization_id: String,
	pub display_name: Option<String>,
	/// `mailbox_status`: `active`, `disabled` or `suspended`.
	pub status: String,
}

const COLUMNS: &str = "id, email, organization_id, display_name, status::text AS status";

/// Whether the organization has this mailbox (`SELECT 1 ... LIMIT 1`; the
/// drafts `assertMailbox` and the deferred send).
pub async fn mailbox_exists(
	db: &PgPool,
	mailbox_id: &str,
	organization_id: &str,
) -> ApiResult<bool> {
	let found: Option<i32> =
		sqlx::query_scalar("SELECT 1 FROM mailbox WHERE id = $1 AND organization_id = $2 LIMIT 1")
			.bind(mailbox_id)
			.bind(organization_id)
			.fetch_optional(db)
			.await
			.map_err(ApiError::internal)?;
	Ok(found.is_some())
}

/// `findMailbox`: the organization's mailbox, checked against the scope.
pub async fn find_mailbox(
	db: &PgPool,
	organization_id: &str,
	mailbox_id: &str,
	scope: &MailboxScope,
) -> ApiResult<Option<MailboxRow>> {
	let row: Option<MailboxRow> = sqlx::query_as(&format!(
		"SELECT {COLUMNS} FROM mailbox WHERE id = $1 AND organization_id = $2 LIMIT 1"
	))
	.bind(mailbox_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)?;
	let Some(row) = row else {
		return Ok(None);
	};
	assert_mailbox_allowed(scope, Some(&row.id))?;
	Ok(Some(row))
}

/// `listMailboxes`: mailboxes a list endpoint covers, the requested ones or
/// all of the organization's (`None`). No particular order, as in TS.
pub async fn list_mailboxes(
	db: &PgPool,
	organization_id: &str,
	mailbox_ids: Option<&[String]>,
) -> ApiResult<Vec<MailboxRow>> {
	match mailbox_ids {
		Some([]) => Ok(Vec::new()),
		Some(ids) => {
			let sql = format!(
				"SELECT {COLUMNS} FROM mailbox WHERE organization_id = $1 AND id = ANY($2)"
			);
			sqlx::query_as(&sql)
				.bind(organization_id)
				.bind(ids)
				.fetch_all(db)
				.await
				.map_err(ApiError::internal)
		}
		None => {
			let sql = format!("SELECT {COLUMNS} FROM mailbox WHERE organization_id = $1");
			sqlx::query_as(&sql)
				.bind(organization_id)
				.fetch_all(db)
				.await
				.map_err(ApiError::internal)
		}
	}
}

/// The mailbox delivering to `email` (`events.ts` `mailboxByEmail`): trimmed
/// and lowercased, any organization. Only for Dovecot's own events.
pub async fn mailbox_by_email(db: &PgPool, email: &str) -> ApiResult<Option<MailboxRow>> {
	let email = reloop_service::scope::normalize_address(email);
	sqlx::query_as(&format!(
		"SELECT {COLUMNS} FROM mailbox WHERE email = $1 LIMIT 1"
	))
	.bind(email)
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)
}

/// `resolveMessage`: the mailbox and GUID a Dovecot message id names.
pub async fn resolve_message(
	db: &PgPool,
	organization_id: &str,
	message_id: &str,
	scope: &MailboxScope,
) -> ApiResult<Option<(MailboxRow, String)>> {
	let Some(r) = parse_message_id(message_id) else {
		return Ok(None);
	};
	Ok(find_mailbox(db, organization_id, &r.mailbox_id, scope)
		.await?
		.map(|row| (row, r.guid)))
}

/// `resolveThread`: the mailbox and root Message-ID a thread id names.
pub async fn resolve_thread(
	db: &PgPool,
	organization_id: &str,
	thread_id: &str,
	scope: &MailboxScope,
) -> ApiResult<Option<(MailboxRow, String)>> {
	let Some(r) = parse_thread_id(thread_id) else {
		return Ok(None);
	};
	Ok(find_mailbox(db, organization_id, &r.mailbox_id, scope)
		.await?
		.map(|row| (row, r.root)))
}
