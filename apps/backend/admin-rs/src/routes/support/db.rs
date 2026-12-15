//! Every SQL query the support routes run.
//!
//! A conversation row carries both sides' unread counts (TS ran one count
//! query per conversation and audience, `mapConversation`), so a list is one
//! query and each audience's view is built from the same row with
//! [`ConversationRow::view`].

use chrono::NaiveDateTime;
use sqlx::{FromRow, PgConnection};

use crate::{
	extract::contains_pattern,
	models::{ConversationStatus, SenderRole, SupportConversation, SupportMessage},
};

/// `DEFAULT_MESSAGE_LIMIT`: messages loaded with a conversation.
pub const DEFAULT_MESSAGE_LIMIT: i64 = 200;

/// `conversationSelect` plus both unread counts. Unread is the other side's
/// messages after this side's last read (all of them when never read).
const CONVERSATION_SELECT: &str = r#"
	SELECT
		c.id, c.user_id, c.organization_id, c.status, c.last_message_at,
		c.last_message_preview, c.created_at, c.updated_at,
		u.name AS user_name, u.email AS user_email, u.image AS user_image,
		c.user_last_read_at, c.admin_last_read_at,
		greatest(
			c.user_last_read_at,
			(SELECT max(m.created_at) FROM support_message m
			 WHERE m.conversation_id = c.id AND m.sender_role = 'user')
		) AS customer_last_active_at,
		(SELECT count(*) FROM support_message m
		 WHERE m.conversation_id = c.id AND m.sender_role = 'user'
		   AND (c.admin_last_read_at IS NULL OR m.created_at > c.admin_last_read_at)
		) AS admin_unread,
		(SELECT count(*) FROM support_message m
		 WHERE m.conversation_id = c.id AND m.sender_role = 'admin'
		   AND (c.user_last_read_at IS NULL OR m.created_at > c.user_last_read_at)
		) AS user_unread
	FROM support_conversation c
	INNER JOIN "user" u ON u.id = c.user_id
"#;

#[derive(Debug, Clone, FromRow)]
pub struct ConversationRow {
	pub id: String,
	pub user_id: String,
	pub organization_id: Option<String>,
	pub status: ConversationStatus,
	pub last_message_at: NaiveDateTime,
	pub last_message_preview: Option<String>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
	pub user_name: Option<String>,
	pub user_email: Option<String>,
	pub user_image: Option<String>,
	pub user_last_read_at: Option<NaiveDateTime>,
	pub admin_last_read_at: Option<NaiveDateTime>,
	pub customer_last_active_at: Option<NaiveDateTime>,
	pub admin_unread: i64,
	pub user_unread: i64,
}

impl ConversationRow {
	/// `mapConversation(row, isPlatformAdmin)`: the conversation as one side
	/// sees it (the unread count differs).
	pub fn view(&self, for_admin: bool) -> SupportConversation {
		SupportConversation {
			id: self.id.clone(),
			user_id: self.user_id.clone(),
			organization_id: self.organization_id.clone(),
			status: self.status,
			last_message_at: self.last_message_at,
			last_message_preview: self.last_message_preview.clone(),
			created_at: self.created_at,
			updated_at: self.updated_at,
			user_name: self.user_name.clone(),
			user_email: self.user_email.clone(),
			user_image: self.user_image.clone(),
			user_last_read_at: self.user_last_read_at,
			admin_last_read_at: self.admin_last_read_at,
			customer_last_active_at: self.customer_last_active_at,
			unread_count: if for_admin {
				self.admin_unread
			} else {
				self.user_unread
			},
		}
	}
}

#[derive(Debug, Clone, FromRow)]
pub struct MessageRow {
	pub id: String,
	pub conversation_id: String,
	pub sender_user_id: String,
	pub sender_role: SenderRole,
	pub body: String,
	pub created_at: NaiveDateTime,
	pub sender_name: Option<String>,
	pub sender_email: Option<String>,
	pub sender_image: Option<String>,
}

impl From<MessageRow> for SupportMessage {
	fn from(row: MessageRow) -> Self {
		Self {
			id: row.id,
			conversation_id: row.conversation_id,
			sender_user_id: row.sender_user_id,
			sender_role: row.sender_role,
			body: row.body,
			created_at: row.created_at,
			sender_name: row.sender_name,
			sender_email: row.sender_email,
			sender_image: row.sender_image,
		}
	}
}

/// `getConversationRow`.
pub async fn conversation(
	conn: &mut PgConnection,
	conversation_id: &str,
) -> sqlx::Result<Option<ConversationRow>> {
	sqlx::query_as::<_, ConversationRow>(&format!("{CONVERSATION_SELECT} WHERE c.id = $1 LIMIT 1"))
		.bind(conversation_id)
		.fetch_optional(conn)
		.await
}

/// The user's open conversation (at most one, by a partial unique index).
pub async fn open_conversation_of(
	conn: &mut PgConnection,
	user_id: &str,
) -> sqlx::Result<Option<ConversationRow>> {
	sqlx::query_as::<_, ConversationRow>(&format!(
		"{CONVERSATION_SELECT} WHERE c.user_id = $1 AND c.status = 'open' LIMIT 1"
	))
	.bind(user_id)
	.fetch_optional(conn)
	.await
}

/// Inserts an open conversation; `None` when the user already has one (a
/// concurrent request won the one-open-per-user index).
pub async fn insert_open_conversation(
	conn: &mut PgConnection,
	user_id: &str,
	organization_id: Option<&str>,
	now: NaiveDateTime,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"INSERT INTO support_conversation
			(id, user_id, organization_id, status, user_last_read_at,
			 last_message_at, created_at, updated_at)
		 VALUES ($1, $2, $3, 'open', $4, $4, $4, $4)
		 ON CONFLICT (user_id) WHERE status = 'open' DO NOTHING
		 RETURNING id",
	)
	.bind(format!("scv_{}", cuid2::create_id()))
	.bind(user_id)
	.bind(organization_id)
	.bind(now)
	.fetch_optional(conn)
	.await
}

/// `listMessagesForConversation`: the newest `limit` messages after
/// skipping `offset` (paging back in time), in chronological order, and the
/// conversation's message count.
pub async fn messages(
	conn: &mut PgConnection,
	conversation_id: &str,
	limit: i64,
	offset: i64,
) -> sqlx::Result<(Vec<SupportMessage>, i64)> {
	let total: i64 =
		sqlx::query_scalar("SELECT count(*) FROM support_message WHERE conversation_id = $1")
			.bind(conversation_id)
			.fetch_one(&mut *conn)
			.await?;
	let mut rows = sqlx::query_as::<_, MessageRow>(
		r#"SELECT m.id, m.conversation_id, m.sender_user_id, m.sender_role, m.body,
			m.created_at, u.name AS sender_name, u.email AS sender_email,
			u.image AS sender_image
		 FROM support_message m
		 INNER JOIN "user" u ON u.id = m.sender_user_id
		 WHERE m.conversation_id = $1
		 ORDER BY m.created_at DESC, m.id DESC
		 LIMIT $2 OFFSET $3"#,
	)
	.bind(conversation_id)
	.bind(limit)
	.bind(offset)
	.fetch_all(conn)
	.await?;
	rows.reverse();
	Ok((rows.into_iter().map(SupportMessage::from).collect(), total))
}

/// `listConversationsController`'s page and total, newest activity first.
pub async fn list_conversations(
	conn: &mut PgConnection,
	status: Option<ConversationStatus>,
	q: Option<&str>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<(Vec<ConversationRow>, i64)> {
	let pattern = q.map(contains_pattern);
	const FILTER: &str = r#"
		WHERE ($1::support_conversation_status IS NULL OR c.status = $1)
		  AND ($2::text IS NULL
		       OR u.email ILIKE $2 ESCAPE '\'
		       OR coalesce(u.name, '') ILIKE $2 ESCAPE '\')
	"#;
	let total: i64 = sqlx::query_scalar(&format!(
		r#"SELECT count(*) FROM support_conversation c
		   INNER JOIN "user" u ON u.id = c.user_id {FILTER}"#
	))
	.bind(status)
	.bind(pattern.as_deref())
	.fetch_one(&mut *conn)
	.await?;
	let rows = sqlx::query_as::<_, ConversationRow>(&format!(
		"{CONVERSATION_SELECT} {FILTER} ORDER BY c.last_message_at DESC, c.id DESC LIMIT $3 OFFSET $4"
	))
	.bind(status)
	.bind(pattern.as_deref())
	.bind(limit)
	.bind(offset)
	.fetch_all(conn)
	.await?;
	Ok((rows, total))
}

/// Another open conversation of the same user, if any.
pub async fn other_open_conversation(
	conn: &mut PgConnection,
	user_id: &str,
	conversation_id: &str,
) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM support_conversation
		 WHERE user_id = $1 AND status = 'open' AND id <> $2)",
	)
	.bind(user_id)
	.bind(conversation_id)
	.fetch_one(conn)
	.await
}

pub async fn set_status(
	conn: &mut PgConnection,
	conversation_id: &str,
	status: ConversationStatus,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query("UPDATE support_conversation SET status = $2, updated_at = $3 WHERE id = $1")
		.bind(conversation_id)
		.bind(status)
		.bind(now)
		.execute(conn)
		.await?;
	Ok(())
}

/// Marks the thread read up to `now` for one side.
pub async fn mark_read(
	conn: &mut PgConnection,
	conversation_id: &str,
	for_admin: bool,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	let sql = if for_admin {
		"UPDATE support_conversation SET admin_last_read_at = $2, updated_at = $2 WHERE id = $1"
	} else {
		"UPDATE support_conversation SET user_last_read_at = $2, updated_at = $2 WHERE id = $1"
	};
	sqlx::query(sql)
		.bind(conversation_id)
		.bind(now)
		.execute(conn)
		.await?;
	Ok(())
}

pub struct InsertedMessage {
	pub id: String,
	pub created_at: NaiveDateTime,
}

/// Stores a message only while the conversation is open, and moves the
/// conversation's last-message fields and the sender's read mark, in one
/// statement. `None` when the conversation is (now) closed.
#[allow(clippy::too_many_arguments)]
pub async fn insert_message(
	conn: &mut PgConnection,
	conversation_id: &str,
	sender_user_id: &str,
	sender_role: SenderRole,
	sender_is_admin: bool,
	body: &str,
	preview: &str,
	now: NaiveDateTime,
) -> sqlx::Result<Option<InsertedMessage>> {
	// The sender has read up through their own message.
	let read_column = if sender_is_admin {
		"admin_last_read_at"
	} else {
		"user_last_read_at"
	};
	let row: Option<(String, NaiveDateTime)> = sqlx::query_as(&format!(
		"WITH conv AS (
			UPDATE support_conversation
			SET last_message_at = $5, last_message_preview = $6, updated_at = $5,
				{read_column} = $5
			WHERE id = $1 AND status = 'open'
			RETURNING id
		)
		INSERT INTO support_message (id, conversation_id, sender_user_id, sender_role, body, created_at)
		SELECT $7, conv.id, $2, $3, $4, $5 FROM conv
		RETURNING id, created_at"
	))
	.bind(conversation_id)
	.bind(sender_user_id)
	.bind(sender_role)
	.bind(body)
	.bind(now)
	.bind(preview)
	.bind(format!("smsg_{}", cuid2::create_id()))
	.fetch_optional(conn)
	.await?;
	Ok(row.map(|(id, created_at)| InsertedMessage { id, created_at }))
}

#[derive(Debug, Clone, Default, FromRow)]
pub struct UserProfile {
	pub name: Option<String>,
	pub email: Option<String>,
	pub image: Option<String>,
}

pub async fn user_profile(
	conn: &mut PgConnection,
	user_id: &str,
) -> sqlx::Result<Option<UserProfile>> {
	sqlx::query_as(r#"SELECT name, email, image FROM "user" WHERE id = $1"#)
		.bind(user_id)
		.fetch_optional(conn)
		.await
}

pub async fn organization_name<'e>(
	executor: impl sqlx::PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar("SELECT name FROM organization WHERE id = $1")
		.bind(organization_id)
		.fetch_optional(executor)
		.await
}

/// `getUnreadCountController` for a platform admin: customer messages not
/// yet read by an admin, over every open conversation.
pub async fn admin_unread_total(conn: &mut PgConnection) -> sqlx::Result<i64> {
	sqlx::query_scalar(
		"SELECT count(*) FROM support_message m
		 INNER JOIN support_conversation c ON c.id = m.conversation_id
		 WHERE c.status = 'open' AND m.sender_role = 'user'
		   AND (c.admin_last_read_at IS NULL OR m.created_at > c.admin_last_read_at)",
	)
	.fetch_one(conn)
	.await
}

/// `getUnreadCountController` for a customer: admin replies in their open
/// conversation after their last read.
pub async fn user_unread_total(conn: &mut PgConnection, user_id: &str) -> sqlx::Result<i64> {
	sqlx::query_scalar(
		"SELECT count(*) FROM support_message m
		 INNER JOIN support_conversation c ON c.id = m.conversation_id
		 WHERE c.user_id = $1 AND c.status = 'open' AND m.sender_role = 'admin'
		   AND (c.user_last_read_at IS NULL OR m.created_at > c.user_last_read_at)",
	)
	.bind(user_id)
	.fetch_one(conn)
	.await
}
