//! Support conversation logic (`support.controllers.ts`). The REST routes,
//! the socket, sending-ips (`notify-owner`) and the signup welcome all go
//! through these.
//!
//! They take a connection rather than the pool so a caller can run them in
//! its own transaction (`&mut *tx`), e.g. sending-ips keeps its audit row and
//! the support message in one commit. With the pool:
//! `let mut conn = state.db.acquire().await.map_err(ApiError::internal)?;`
//!
//! After [`create_message`], broadcast the result with
//! `state.support.broadcast_conversation_update(..)` (see `hub.rs`).

use reloop_service::{
	ApiError, ApiResult,
	cache::{Redis, RedisCache},
	middleware::route_limit::{RouteLimit, RouteLimitOutcome, check_route_limit},
};
use serde_json::json;
use sqlx::{Connection, PgConnection};

use super::{
	db::{self, ConversationRow, DEFAULT_MESSAGE_LIMIT},
	errors,
};
use crate::{
	audit::{AdminAuditEntry, now_millis},
	cache::first_within,
	extract::js_len,
	models::{ConversationStatus, SenderRole, SupportConversation, SupportMessage},
	slack::SupportAlert,
	state::AppState,
};

/// `MESSAGE_PREVIEW_LEN`: characters kept in `lastMessagePreview`.
const MESSAGE_PREVIEW_LEN: usize = 120;
/// Longest message body, in UTF-16 code units like the TS `length` check.
pub const MAX_MESSAGE_LEN: usize = 4000;

/// `getOrCreateMyConversationController`'s result.
#[derive(Debug, Clone)]
pub struct ConversationWithMessages {
	/// The customer's view.
	pub conversation: SupportConversation,
	/// The admin view, for the lobby broadcast when `created`.
	pub conversation_for_admin: SupportConversation,
	pub messages: Vec<SupportMessage>,
	/// Whether this call opened the conversation.
	pub created: bool,
}

/// The caller's open conversation, if any (`supportMyConversationResponse`).
#[derive(Debug, Clone)]
pub struct MyConversation {
	pub conversation: Option<SupportConversation>,
	pub messages: Vec<SupportMessage>,
}

/// Customer messages per user, over REST and every socket together. TS had
/// no limit, so one user could insert hundreds of rows a second, flood every
/// admin's socket queue and the Slack webhook. A person typing in the chat
/// stays well under it.
pub const SEND_LIMIT: RouteLimit = RouteLimit {
	namespace: "support-send",
	max: 15,
	window_seconds: 60,
};

/// At most one Slack alert per conversation in this many seconds; later
/// customer messages in the window are in the thread the alert links to.
pub const SLACK_ALERT_WINDOW_SECONDS: u64 = 60;

/// The raw Redis key [`SEND_LIMIT`] counts on, shared by every replica.
pub fn send_limit_key(user_id: &str) -> String {
	format!("admin:support:send:{user_id}")
}

/// The `admin:`-prefixed key that coalesces Slack alerts for a conversation.
pub fn slack_alert_key(conversation_id: &str) -> String {
	format!("slack:support:{conversation_id}")
}

/// Counts one message against the sender's [`SEND_LIMIT`]: `Some` with the
/// outcome when over it. Platform admins are not limited (replies, the
/// signup welcome and sending-ips notices). Fails open when Redis is down.
pub async fn check_send_limit(
	redis: &Redis,
	user_id: &str,
	is_platform_admin: bool,
) -> Option<RouteLimitOutcome> {
	if is_platform_admin {
		return None;
	}
	let outcome = check_route_limit(redis, &send_limit_key(user_id), &SEND_LIMIT).await;
	outcome.limited.then_some(outcome)
}

/// The socket's error text for a limited send.
pub fn send_limited_message(retry_after: i64) -> String {
	format!("Too many messages. Wait {retry_after} second(s) before sending again.")
}

/// `createMessageController`'s input.
#[derive(Debug, Clone)]
pub struct NewMessage<'a> {
	pub conversation_id: &'a str,
	pub sender_user_id: &'a str,
	pub sender_role: SenderRole,
	pub body: &'a str,
	pub is_platform_admin: bool,
}

/// `createMessageController`'s result: the message and the conversation as
/// each side sees it, ready for `SupportHub::broadcast_conversation_update`.
#[derive(Debug, Clone)]
pub struct CreatedMessage {
	pub message: SupportMessage,
	pub conversation_for_admin: SupportConversation,
	pub conversation_for_user: SupportConversation,
}

impl CreatedMessage {
	/// The conversation as the sender sees it (the REST response).
	pub fn for_sender(&self, is_platform_admin: bool) -> &SupportConversation {
		if is_platform_admin {
			&self.conversation_for_admin
		} else {
			&self.conversation_for_user
		}
	}
}

/// `previewFromBody`: the trimmed body, cut to 120 characters with `…`.
pub fn preview_from_body(body: &str) -> String {
	let trimmed = body.trim();
	if trimmed.chars().count() <= MESSAGE_PREVIEW_LEN {
		return trimmed.to_string();
	}
	let mut preview: String = trimmed.chars().take(MESSAGE_PREVIEW_LEN - 1).collect();
	preview.push('…');
	preview
}

/// The trimmed body, or the 400 `createMessageController` answers.
pub fn validate_body(body: &str) -> ApiResult<&str> {
	let trimmed = body.trim();
	if trimmed.is_empty() {
		return Err(errors::body_required());
	}
	if js_len(trimmed) > MAX_MESSAGE_LEN {
		return Err(errors::body_too_long());
	}
	Ok(trimmed)
}

/// Whether `user_id` may see the conversation: its customer, or any
/// platform admin.
pub fn can_access(row: &ConversationRow, user_id: &str, is_platform_admin: bool) -> bool {
	is_platform_admin || row.user_id == user_id
}

async fn load(conn: &mut PgConnection, conversation_id: &str) -> ApiResult<ConversationRow> {
	db::conversation(conn, conversation_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(errors::conversation_not_found)
}

/// [`load`] plus the ownership check (403 with `why`).
async fn load_for(
	conn: &mut PgConnection,
	conversation_id: &str,
	user_id: &str,
	is_platform_admin: bool,
	why: &'static str,
) -> ApiResult<ConversationRow> {
	let row = load(conn, conversation_id).await?;
	if !can_access(&row, user_id, is_platform_admin) {
		return Err(errors::forbidden(why));
	}
	Ok(row)
}

/// The newest messages, as `is_platform_admin` may see them
/// ([`SupportMessage::for_viewer`]).
async fn latest_messages(
	conn: &mut PgConnection,
	conversation_id: &str,
	is_platform_admin: bool,
) -> ApiResult<Vec<SupportMessage>> {
	messages_for(
		conn,
		conversation_id,
		is_platform_admin,
		DEFAULT_MESSAGE_LIMIT,
		0,
	)
	.await
	.map(|(items, _)| items)
}

async fn messages_for(
	conn: &mut PgConnection,
	conversation_id: &str,
	is_platform_admin: bool,
	limit: i64,
	offset: i64,
) -> ApiResult<(Vec<SupportMessage>, i64)> {
	let (items, total) = db::messages(conn, conversation_id, limit, offset)
		.await
		.map_err(ApiError::internal)?;
	let items = items
		.into_iter()
		.map(|message| message.for_viewer(is_platform_admin))
		.collect();
	Ok((items, total))
}

/// `getOrCreateMyConversationController`: the user's open conversation,
/// created when there is none. A concurrent create is absorbed: the insert
/// skips on the one-open-conversation-per-user index and the winner's
/// conversation is returned.
pub async fn get_or_create_my_conversation(
	conn: &mut PgConnection,
	user_id: &str,
	organization_id: Option<&str>,
) -> ApiResult<ConversationWithMessages> {
	if let Some(existing) = db::open_conversation_of(conn, user_id)
		.await
		.map_err(ApiError::internal)?
	{
		let messages = latest_messages(conn, &existing.id, false).await?;
		return Ok(ConversationWithMessages {
			conversation: existing.view(false),
			conversation_for_admin: existing.view(true),
			messages,
			created: false,
		});
	}

	let inserted = db::insert_open_conversation(conn, user_id, organization_id, now_millis())
		.await
		.map_err(ApiError::internal)?;
	let created = inserted.is_some();
	let row = match inserted {
		Some(id) => db::conversation(conn, &id).await,
		None => db::open_conversation_of(conn, user_id).await,
	}
	.map_err(ApiError::internal)?
	.ok_or_else(errors::load_failed)?;
	let messages = if created {
		Vec::new()
	} else {
		latest_messages(conn, &row.id, false).await?
	};
	Ok(ConversationWithMessages {
		conversation: row.view(false),
		conversation_for_admin: row.view(true),
		messages,
		created,
	})
}

/// `getMyConversationController`.
pub async fn get_my_conversation(
	conn: &mut PgConnection,
	user_id: &str,
) -> ApiResult<MyConversation> {
	let Some(existing) = db::open_conversation_of(conn, user_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Ok(MyConversation {
			conversation: None,
			messages: Vec::new(),
		});
	};
	let messages = latest_messages(conn, &existing.id, false).await?;
	Ok(MyConversation {
		conversation: Some(existing.view(false)),
		messages,
	})
}

/// `listConversationsController`: admin views, newest activity first.
pub async fn list_conversations(
	conn: &mut PgConnection,
	status: Option<ConversationStatus>,
	q: Option<&str>,
	limit: i64,
	offset: i64,
) -> ApiResult<(Vec<SupportConversation>, i64)> {
	let q = q.map(str::trim).filter(|q| !q.is_empty());
	let (rows, total) = db::list_conversations(conn, status, q, limit, offset)
		.await
		.map_err(ApiError::internal)?;
	Ok((rows.iter().map(|row| row.view(true)).collect(), total))
}

/// `getConversationController`.
pub async fn get_conversation(
	conn: &mut PgConnection,
	conversation_id: &str,
	user_id: &str,
	is_platform_admin: bool,
) -> ApiResult<(SupportConversation, Vec<SupportMessage>)> {
	let row = load_for(
		conn,
		conversation_id,
		user_id,
		is_platform_admin,
		errors::ACCESS_OWN,
	)
	.await?;
	let messages = latest_messages(conn, &row.id, is_platform_admin).await?;
	Ok((row.view(is_platform_admin), messages))
}

/// `listMessagesController`.
pub async fn list_messages(
	conn: &mut PgConnection,
	conversation_id: &str,
	user_id: &str,
	is_platform_admin: bool,
	limit: i64,
	offset: i64,
) -> ApiResult<(Vec<SupportMessage>, i64)> {
	let row = load_for(
		conn,
		conversation_id,
		user_id,
		is_platform_admin,
		errors::ACCESS_OWN,
	)
	.await?;
	messages_for(conn, &row.id, is_platform_admin, limit, offset).await
}

/// Both views of a conversation after a change.
pub struct ConversationViews {
	pub for_admin: SupportConversation,
	pub for_user: SupportConversation,
}

impl ConversationViews {
	fn of(row: &ConversationRow) -> Self {
		Self {
			for_admin: row.view(true),
			for_user: row.view(false),
		}
	}

	pub fn for_viewer(&self, is_platform_admin: bool) -> &SupportConversation {
		if is_platform_admin {
			&self.for_admin
		} else {
			&self.for_user
		}
	}
}

/// `markConversationReadController`.
pub async fn mark_read(
	conn: &mut PgConnection,
	conversation_id: &str,
	user_id: &str,
	is_platform_admin: bool,
) -> ApiResult<ConversationViews> {
	load_for(
		conn,
		conversation_id,
		user_id,
		is_platform_admin,
		errors::READ_OWN,
	)
	.await?;
	db::mark_read(conn, conversation_id, is_platform_admin, now_millis())
		.await
		.map_err(ApiError::internal)?;
	let updated = db::conversation(conn, conversation_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(errors::mark_read_failed)?;
	Ok(ConversationViews::of(&updated))
}

/// `updateConversationStatusController`: the change and its audit row
/// commit together. Reopening fails with 409 while the customer has another
/// open conversation, including one opened concurrently.
pub async fn update_status(
	conn: &mut PgConnection,
	conversation_id: &str,
	status: ConversationStatus,
	actor_user_id: &str,
) -> ApiResult<ConversationViews> {
	let row = load(conn, conversation_id).await?;
	if status == ConversationStatus::Open
		&& row.status == ConversationStatus::Closed
		&& db::other_open_conversation(conn, &row.user_id, &row.id)
			.await
			.map_err(ApiError::internal)?
	{
		return Err(errors::already_open());
	}

	let audit = AdminAuditEntry::new(
		actor_user_id,
		format!("support_conversation.{}", status_name(status)),
		"support_conversation",
	)
	.resource(conversation_id)
	.organization_opt(row.organization_id.as_deref())
	.metadata(json!({
		"previousStatus": status_name(row.status),
		"customerUserId": row.user_id,
	}));
	let mut tx = conn.begin().await.map_err(ApiError::internal)?;
	if let Err(error) = db::set_status(&mut tx, conversation_id, status, now_millis()).await {
		return Err(if is_unique_violation(&error) {
			errors::already_open()
		} else {
			ApiError::internal(error)
		});
	}
	audit.write(&mut *tx).await.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;

	let updated = db::conversation(conn, conversation_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(errors::update_failed)?;
	Ok(ConversationViews::of(&updated))
}

fn status_name(status: ConversationStatus) -> &'static str {
	match status {
		ConversationStatus::Open => "open",
		ConversationStatus::Closed => "closed",
	}
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
	error
		.as_database_error()
		.is_some_and(|e| e.code().as_deref() == Some("23505"))
}

/// `getUnreadCountController`: for an admin, unread customer messages over
/// every open conversation; for a customer, unread replies in theirs.
pub async fn unread_count(
	conn: &mut PgConnection,
	user_id: &str,
	is_platform_admin: bool,
) -> ApiResult<i64> {
	if is_platform_admin {
		db::admin_unread_total(conn).await
	} else {
		db::user_unread_total(conn, user_id).await
	}
	.map_err(ApiError::internal)
}

/// `assertConversationAccess`: the conversation as the caller sees it, or
/// `None` when it does not exist or is someone else's.
pub async fn conversation_access(
	conn: &mut PgConnection,
	conversation_id: &str,
	user_id: &str,
	is_platform_admin: bool,
) -> ApiResult<Option<SupportConversation>> {
	let row = db::conversation(conn, conversation_id)
		.await
		.map_err(ApiError::internal)?;
	Ok(row
		.filter(|row| can_access(row, user_id, is_platform_admin))
		.map(|row| row.view(is_platform_admin)))
}

/// `createMessageController`: validates and stores a message, updates the
/// conversation and alerts Slack for customer messages (`state.slack`,
/// in the background; an alert never fails the send).
pub async fn create_message(
	state: &AppState,
	conn: &mut PgConnection,
	input: NewMessage<'_>,
) -> ApiResult<CreatedMessage> {
	let body = validate_body(input.body)?;
	let conversation = load_for(
		conn,
		input.conversation_id,
		input.sender_user_id,
		input.is_platform_admin,
		errors::SEND_OWN,
	)
	.await?;
	if conversation.status == ConversationStatus::Closed {
		return Err(errors::conversation_closed());
	}

	// Stored only while the conversation is still open (it may have been
	// closed since the check above).
	let inserted = db::insert_message(
		conn,
		&conversation.id,
		input.sender_user_id,
		input.sender_role,
		input.is_platform_admin,
		body,
		&preview_from_body(body),
		now_millis(),
	)
	.await
	.map_err(ApiError::internal)?
	.ok_or_else(errors::conversation_closed)?;

	let sender = db::user_profile(conn, input.sender_user_id)
		.await
		.map_err(ApiError::internal)?
		.unwrap_or_default();
	let message = SupportMessage {
		id: inserted.id,
		conversation_id: conversation.id.clone(),
		sender_user_id: input.sender_user_id.to_string(),
		sender_role: input.sender_role,
		body: body.to_string(),
		created_at: inserted.created_at,
		sender_name: sender.name.clone(),
		sender_email: sender.email.clone(),
		sender_image: sender.image.clone(),
	};

	let updated = db::conversation(conn, &conversation.id)
		.await
		.map_err(ApiError::internal)?
		.unwrap_or(conversation.clone());

	// An admin already in the thread sees the message live.
	if input.sender_role == SenderRole::User
		&& !state.support.admin_in_conversation(&conversation.id)
		&& claim_slack_alert(&state.cache, &conversation.id).await
	{
		alert_slack(
			state,
			SupportAlert {
				conversation_id: conversation.id.clone(),
				user_name: sender.name.or(conversation.user_name),
				user_email: sender.email.or(conversation.user_email),
				org_name: None,
				org_id: conversation.organization_id,
				body: body.to_string(),
			},
		);
	}

	Ok(CreatedMessage {
		message,
		conversation_for_admin: updated.view(true),
		conversation_for_user: updated.view(false),
	})
}

/// Whether this message should alert Slack: the first customer message in
/// the conversation within [`SLACK_ALERT_WINDOW_SECONDS`].
pub async fn claim_slack_alert(cache: &RedisCache, conversation_id: &str) -> bool {
	first_within(
		cache,
		&slack_alert_key(conversation_id),
		SLACK_ALERT_WINDOW_SECONDS,
	)
	.await
}

/// Posts the customer-message alert in the background, with the
/// organization's name looked up there.
fn alert_slack(state: &AppState, mut alert: SupportAlert) {
	let state = state.clone();
	tokio::spawn(async move {
		if let Some(org_id) = alert.org_id.as_deref() {
			match db::organization_name(&state.db, org_id).await {
				Ok(name) => alert.org_name = name,
				Err(error) => {
					tracing::warn!(error = %error, "Could not load the organization for a support Slack alert");
				}
			}
		}
		state.slack.send_support(&alert).await;
	});
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn previews_are_trimmed_and_cut_at_120_characters() {
		assert_eq!(preview_from_body("  hello \n"), "hello");
		let exact = "a".repeat(120);
		assert_eq!(preview_from_body(&exact), exact);
		let long = "é".repeat(200);
		let preview = preview_from_body(&long);
		assert_eq!(preview.chars().count(), 120);
		assert!(preview.ends_with('…'));
		assert!(preview.starts_with(&"é".repeat(119)));
	}

	#[test]
	fn send_limit_and_alert_keys() {
		assert_eq!(send_limit_key("u1"), "admin:support:send:u1");
		assert_eq!(slack_alert_key("scv_1"), "slack:support:scv_1");
		assert_eq!(
			send_limited_message(12),
			"Too many messages. Wait 12 second(s) before sending again."
		);
	}

	fn local_redis() -> Redis {
		Redis::open("redis://:reloop123@localhost:6379").unwrap()
	}

	#[tokio::test]
	async fn customer_sends_are_limited_and_admins_are_not() {
		let redis = local_redis();
		if redis.ping().await.is_err() {
			eprintln!("skipping: Redis not reachable");
			return;
		}
		let user = format!("test_{}", cuid2::create_id());
		for _ in 0..SEND_LIMIT.max {
			assert!(check_send_limit(&redis, &user, false).await.is_none());
		}
		let limited = check_send_limit(&redis, &user, false).await.unwrap();
		assert!(limited.limited);
		assert!((1..=SEND_LIMIT.window_seconds).contains(&limited.retry_after));
		// Platform admins are never counted.
		assert!(check_send_limit(&redis, &user, true).await.is_none());
	}

	#[tokio::test]
	async fn sends_fail_open_without_redis() {
		let redis = Redis::open("redis://127.0.0.1:1").unwrap();
		assert!(check_send_limit(&redis, "u1", false).await.is_none());
	}

	#[tokio::test]
	async fn slack_alerts_are_coalesced_per_conversation() {
		let redis = local_redis();
		if redis.ping().await.is_err() {
			eprintln!("skipping: Redis not reachable");
			return;
		}
		let cache = crate::cache::open(&redis);
		let conversation = format!("scv_test_{}", cuid2::create_id());
		assert!(claim_slack_alert(&cache, &conversation).await);
		assert!(!claim_slack_alert(&cache, &conversation).await);
		let other = format!("scv_test_{}", cuid2::create_id());
		assert!(claim_slack_alert(&cache, &other).await);
		cache.delete(&slack_alert_key(&conversation)).await;
		cache.delete(&slack_alert_key(&other)).await;
	}

	#[test]
	fn bodies_are_trimmed_and_bounded() {
		assert_eq!(validate_body("  hi  ").unwrap(), "hi");
		assert_eq!(
			validate_body("   \n ").unwrap_err().body.message,
			"Message body is required"
		);
		let at_limit = "x".repeat(MAX_MESSAGE_LEN);
		assert!(validate_body(&format!("  {at_limit}  ")).is_ok());
		let over = validate_body(&"x".repeat(MAX_MESSAGE_LEN + 1)).unwrap_err();
		assert_eq!(over.status, 400);
		assert_eq!(over.body.message, "Message too long");
		// UTF-16 length, as TS: an astral character counts twice.
		assert!(validate_body(&"😀".repeat(2001)).is_err());
		assert!(validate_body(&"😀".repeat(2000)).is_ok());
	}
}
