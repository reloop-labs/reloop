//! The `ai` group's one query.

use sqlx::PgPool;

use super::prompts::MailboxIdentity;

/// The mailbox's `email` and `display_name` (`generateReplyController`).
pub async fn mailbox_identity(
	db: &PgPool,
	mailbox_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<MailboxIdentity>> {
	let row: Option<(String, Option<String>)> = sqlx::query_as(
		"SELECT email, display_name FROM mailbox WHERE id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(mailbox_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await?;
	Ok(row.map(|(email, display_name)| MailboxIdentity {
		email,
		display_name,
	}))
}
