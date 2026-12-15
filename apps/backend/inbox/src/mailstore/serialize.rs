//! `serialize.ts`: maps Dovecot messages and conversations to the inbox API's
//! shapes.
//!
//! These structs serialize in the order the TS functions built their objects,
//! which is what the WebSocket events carry (`JSON.stringify`, no schema).
//! HTTP responses went through Elysia's response normalization instead, so a
//! route builds its own response struct in the order of its 200 schema
//! (`fixtures/ts-openapi.json`), dropping fields the schema lacks (e.g.
//! `GET /v1/threads/{id}` has no `labels`, and a thread message's `email`
//! union is reordered to the inbound or outbound schema).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use reloop_service::{ApiError, ApiResult};
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::PgPool;
use utoipa::ToSchema;

use super::{
	access::MailboxRow,
	content::MessageContent,
	ids::{to_attachment_id, to_message_id},
	message_index::{Address, IndexedMessage, folder},
	threads::{ThreadStatus, ThreadSummary},
};
use crate::models::iso;

/// `LabelRef`: a mailbox label as threads carry it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema, sqlx::FromRow)]
pub struct LabelRef {
	pub id: String,
	pub name: String,
	pub color: String,
}

/// `threadItem()`. Timestamps are `toISOString()` strings.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadItem {
	pub id: String,
	pub mailbox_id: String,
	pub organization_id: String,
	pub subject: Option<String>,
	pub last_message_preview: Option<String>,
	pub last_message_at: String,
	pub status: String,
	pub message_count: usize,
	pub participants: Vec<String>,
	pub is_read: bool,
	pub is_starred: bool,
	pub is_important: bool,
	pub is_pinned: bool,
	/// Always `null` (Dovecot keeps no pin time).
	pub pinned_at: Option<String>,
	pub labels: Vec<LabelRef>,
	/// `lastMessageAt` for threads in trash, else `null`.
	pub deleted_at: Option<String>,
	pub created_at: String,
	pub updated_at: String,
}

/// `attachmentItems()` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentItem {
	pub id: String,
	pub inbound_email_id: String,
	pub filename: String,
	pub content_type: String,
	pub size: i64,
	/// Always `""` (the bytes are in Dovecot).
	pub storage_path: String,
	pub content_disposition: Option<String>,
	pub content_id: Option<String>,
	pub created_at: String,
}

/// `messageItem()`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageItem {
	pub id: String,
	pub mailbox_id: String,
	pub organization_id: String,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	pub cc_emails: Vec<String>,
	pub bcc_emails: Vec<String>,
	pub reply_to: Option<String>,
	pub subject: Option<String>,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub snippet: Option<String>,
	pub size: i64,
	/// `spam` or `received`.
	pub status: String,
	pub is_read: bool,
	pub is_starred: bool,
	pub is_spam: bool,
	pub spam_score: Option<f64>,
	pub message_id: Option<String>,
	pub thread_id: String,
	pub in_reply_to: Option<String>,
	pub references: Vec<String>,
	#[schema(value_type = Option<Object>)]
	pub headers: Option<Map<String, Value>>,
	pub date: Option<String>,
	pub created_at: String,
	pub attachments: Vec<AttachmentItem>,
}

/// An outbound thread message's attachment (`attachmentItems` without
/// `inboundEmailId` and `createdAt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutboundAttachmentItem {
	pub id: String,
	pub filename: String,
	pub content_type: String,
	pub size: i64,
	pub storage_path: String,
	pub content_disposition: Option<String>,
	pub content_id: Option<String>,
}

/// `threadMessageItem().email` for an outbound message, in the TS build
/// order (`...common`, then the outbound fields).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutboundEmail {
	pub id: String,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	pub cc_emails: Vec<String>,
	pub subject: Option<String>,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub created_at: String,
	pub bcc_emails: Vec<String>,
	/// The email log's status, `sent` when there is no log row.
	pub status: String,
	pub error_message: Option<String>,
	pub sent_at: String,
	pub attachments: Vec<OutboundAttachmentItem>,
}

/// `threadMessageItem().email` for an inbound message, in the TS build order.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InboundEmail {
	pub id: String,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	pub cc_emails: Vec<String>,
	pub subject: Option<String>,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub created_at: String,
	pub reply_to: Option<String>,
	pub is_read: bool,
	pub is_starred: bool,
	pub attachments: Vec<AttachmentItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(untagged)]
pub enum ThreadMessageEmail {
	Outbound(OutboundEmail),
	Inbound(InboundEmail),
}

/// `threadMessageItem()`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMessageItem {
	pub id: String,
	pub thread_id: String,
	/// `inbound` or `outbound`.
	pub direction: String,
	pub inbound_email_id: Option<String>,
	pub email_log_id: Option<String>,
	pub from_email: String,
	pub from_name: Option<String>,
	pub subject: Option<String>,
	pub preview: Option<String>,
	pub message_at: String,
	pub error_message: Option<String>,
	pub rfc822_message_id: Option<String>,
	pub in_reply_to: Option<String>,
	pub created_at: String,
	pub email: ThreadMessageEmail,
}

/// Delivery status of a message this organization sent (`sendStatuses`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendStatus {
	/// `email_log.id`.
	pub id: String,
	pub status: String,
	pub error_message: Option<String>,
}

/// `labelsFor`: the mailbox's labels by id.
pub async fn labels_for(db: &PgPool, mailbox_id: &str) -> ApiResult<HashMap<String, LabelRef>> {
	let rows: Vec<LabelRef> =
		sqlx::query_as("SELECT id, name, color FROM email_label WHERE mailbox_id = $1")
			.bind(mailbox_id)
			.fetch_all(db)
			.await
			.map_err(ApiError::internal)?;
	Ok(rows.into_iter().map(|r| (r.id.clone(), r)).collect())
}

/// `isOutbound`: in Sent or Drafts, or sent from the mailbox's address.
pub fn is_outbound(m: &IndexedMessage, mailbox: &MailboxRow) -> bool {
	m.folder == folder::SENT
		|| m.folder == folder::DRAFTS
		|| m.headers
			.from
			.as_ref()
			.is_some_and(|f| f.address == mailbox.email)
}

/// `threadItem`.
pub fn thread_item(
	thread: &ThreadSummary,
	mailbox: &MailboxRow,
	labels: &HashMap<String, LabelRef>,
) -> ThreadItem {
	ThreadItem {
		id: thread.id.clone(),
		mailbox_id: mailbox.id.clone(),
		organization_id: mailbox.organization_id.clone(),
		subject: thread.subject.clone(),
		last_message_preview: thread.last_message_preview.clone(),
		last_message_at: iso(&thread.last_message_at),
		status: thread.status.as_str().to_string(),
		message_count: thread.message_count,
		participants: thread.participants.clone(),
		is_read: thread.is_read,
		is_starred: thread.is_starred,
		is_important: thread.is_important,
		is_pinned: thread.is_pinned,
		pinned_at: None,
		labels: thread
			.label_ids
			.iter()
			.filter_map(|id| labels.get(id).cloned())
			.collect(),
		deleted_at: (thread.status == ThreadStatus::Trash).then(|| iso(&thread.last_message_at)),
		created_at: iso(&thread.created_at),
		updated_at: iso(&thread.last_message_at),
	}
}

/// `attachmentItems`: `createdAt` is `new Date(0)` here; every caller
/// replaces or drops it.
fn attachment_items(
	message_id: &str,
	guid: &str,
	content: Option<&MessageContent>,
	created_at: &DateTime<Utc>,
) -> Vec<AttachmentItem> {
	content
		.map(|c| c.attachments.as_slice())
		.unwrap_or_default()
		.iter()
		.map(|a| AttachmentItem {
			id: to_attachment_id(guid, a.index),
			inbound_email_id: message_id.to_string(),
			filename: a.filename.clone(),
			content_type: a.content_type.clone(),
			size: a.size,
			storage_path: String::new(),
			content_disposition: a.content_disposition.clone(),
			content_id: a.content_id.clone(),
			created_at: iso(created_at),
		})
		.collect()
}

fn addresses(list: &[Address]) -> Vec<String> {
	list.iter().map(|a| a.address.clone()).collect()
}

/// `messageItem`.
pub fn message_item(
	m: &IndexedMessage,
	mailbox: &MailboxRow,
	content: Option<&MessageContent>,
	thread_id: &str,
) -> MessageItem {
	let id = to_message_id(&mailbox.id, &m.guid);
	let is_spam = m.folder == folder::SPAM;
	let attachments = attachment_items(&id, &m.guid, content, &m.received_at);
	MessageItem {
		mailbox_id: mailbox.id.clone(),
		organization_id: mailbox.organization_id.clone(),
		from_email: m
			.headers
			.from
			.as_ref()
			.map(|f| f.address.clone())
			.unwrap_or_default(),
		from_name: m.headers.from.as_ref().and_then(|f| f.name.clone()),
		to_emails: addresses(&m.headers.to),
		cc_emails: addresses(&m.headers.cc),
		bcc_emails: content.map(|c| c.bcc.clone()).unwrap_or_default(),
		reply_to: content.and_then(|c| c.reply_to.clone()),
		subject: m.headers.subject.clone(),
		text_body: content.and_then(|c| c.text.clone()),
		html_body: content.and_then(|c| c.html.clone()),
		snippet: Some(m.headers.snippet.clone()).filter(|s| !s.is_empty()),
		size: m.size,
		status: if is_spam { "spam" } else { "received" }.into(),
		is_read: m.has_flag("\\Seen"),
		is_starred: m.has_flag("\\Flagged"),
		is_spam,
		spam_score: content.and_then(|c| c.spam_score),
		message_id: m.headers.message_id.clone(),
		thread_id: thread_id.to_string(),
		in_reply_to: m.headers.in_reply_to.clone(),
		references: m.headers.references.clone(),
		headers: content.map(|c| c.headers.clone()),
		date: m.headers.date.as_ref().map(iso),
		created_at: iso(&m.received_at),
		attachments,
		id,
	}
}

/// `sendStatuses`: delivery status of messages this organization sent, by
/// Message-ID (`email_log.rfc_message_id`).
pub async fn send_statuses(
	db: &PgPool,
	organization_id: &str,
	message_ids: &[String],
) -> ApiResult<HashMap<String, SendStatus>> {
	let ids: Vec<&String> = message_ids.iter().filter(|id| !id.is_empty()).collect();
	if ids.is_empty() {
		return Ok(HashMap::new());
	}
	let rows: Vec<(String, Option<String>, String, Option<String>)> = sqlx::query_as(
		"SELECT id, rfc_message_id, status::text, error_message FROM email_log \
		 WHERE organization_id = $1 AND rfc_message_id = ANY($2)",
	)
	.bind(organization_id)
	.bind(&ids)
	.fetch_all(db)
	.await
	.map_err(ApiError::internal)?;
	Ok(rows
		.into_iter()
		.filter_map(|(id, message_id, status, error_message)| {
			let message_id = message_id.filter(|m| !m.is_empty())?;
			Some((
				message_id,
				SendStatus {
					id,
					status,
					error_message,
				},
			))
		})
		.collect())
}

/// `threadMessageItem`.
pub fn thread_message_item(
	m: &IndexedMessage,
	mailbox: &MailboxRow,
	content: Option<&MessageContent>,
	thread_id: &str,
	sent: Option<&SendStatus>,
) -> ThreadMessageItem {
	let id = to_message_id(&mailbox.id, &m.guid);
	let outbound = is_outbound(m, mailbox);
	let from_email = m
		.headers
		.from
		.as_ref()
		.map(|f| f.address.clone())
		.unwrap_or_default();
	let from_name = m.headers.from.as_ref().and_then(|f| f.name.clone());
	let received_at = iso(&m.received_at);
	let attachments = attachment_items(&id, &m.guid, content, &m.received_at);
	let email = if outbound {
		ThreadMessageEmail::Outbound(OutboundEmail {
			id: id.clone(),
			from_email: from_email.clone(),
			from_name: from_name.clone(),
			to_emails: addresses(&m.headers.to),
			cc_emails: addresses(&m.headers.cc),
			subject: m.headers.subject.clone(),
			text_body: content.and_then(|c| c.text.clone()),
			html_body: content.and_then(|c| c.html.clone()),
			created_at: received_at.clone(),
			bcc_emails: content.map(|c| c.bcc.clone()).unwrap_or_default(),
			status: sent.map_or_else(|| "sent".to_string(), |s| s.status.clone()),
			error_message: sent.and_then(|s| s.error_message.clone()),
			sent_at: received_at.clone(),
			attachments: attachments
				.into_iter()
				.map(|a| OutboundAttachmentItem {
					id: a.id,
					filename: a.filename,
					content_type: a.content_type,
					size: a.size,
					storage_path: a.storage_path,
					content_disposition: a.content_disposition,
					content_id: a.content_id,
				})
				.collect(),
		})
	} else {
		ThreadMessageEmail::Inbound(InboundEmail {
			id: id.clone(),
			from_email: from_email.clone(),
			from_name: from_name.clone(),
			to_emails: addresses(&m.headers.to),
			cc_emails: addresses(&m.headers.cc),
			subject: m.headers.subject.clone(),
			text_body: content.and_then(|c| c.text.clone()),
			html_body: content.and_then(|c| c.html.clone()),
			created_at: received_at.clone(),
			reply_to: content.and_then(|c| c.reply_to.clone()),
			is_read: m.has_flag("\\Seen"),
			is_starred: m.has_flag("\\Flagged"),
			attachments,
		})
	};
	ThreadMessageItem {
		thread_id: thread_id.to_string(),
		direction: if outbound { "outbound" } else { "inbound" }.into(),
		inbound_email_id: (!outbound).then(|| id.clone()),
		email_log_id: sent.map(|s| s.id.clone()),
		from_email,
		from_name,
		subject: m.headers.subject.clone(),
		preview: Some(m.headers.snippet.clone()).filter(|s| !s.is_empty()),
		message_at: received_at.clone(),
		error_message: sent.and_then(|s| s.error_message.clone()),
		rfc822_message_id: m.headers.message_id.clone(),
		in_reply_to: m.headers.in_reply_to.clone(),
		created_at: received_at,
		email,
		id,
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::mailstore::{
		content::AttachmentMeta, message_index::MessageHeaders, threads::ThreadStatus,
	};
	use chrono::TimeZone;
	use serde_json::json;

	fn mailbox() -> MailboxRow {
		MailboxRow {
			id: "mbx_1".into(),
			email: "me@x.com".into(),
			organization_id: "org_1".into(),
			display_name: None,
			status: "active".into(),
		}
	}

	fn message(folder: &str, from: &str) -> IndexedMessage {
		IndexedMessage {
			headers: MessageHeaders {
				message_id: Some("<m@x>".into()),
				in_reply_to: None,
				references: vec![],
				subject: Some("Hi".into()),
				from: Some(Address {
					address: from.into(),
					name: None,
				}),
				to: vec![Address {
					address: "me@x.com".into(),
					name: None,
				}],
				cc: vec![],
				date: None,
				snippet: String::new(),
			},
			guid: "0123456789abcdef0123456789abcdef".into(),
			folder: folder.into(),
			uid: 1,
			flags: vec!["\\Seen".into()],
			received_at: Utc.timestamp_millis_opt(1_700_000_000_123).unwrap(),
			size: 10,
			root: "<m@x>".into(),
		}
	}

	fn content() -> MessageContent {
		MessageContent {
			text: Some("t".into()),
			html: None,
			reply_to: None,
			bcc: vec![],
			headers: serde_json::Map::new(),
			spam_score: None,
			attachments: vec![AttachmentMeta {
				index: 0,
				filename: "a.txt".into(),
				content_type: "text/plain".into(),
				size: 3,
				content_disposition: Some("attachment".into()),
				content_id: None,
			}],
		}
	}

	#[test]
	fn outbound_is_sent_drafts_or_own_address() {
		let b = mailbox();
		assert!(is_outbound(&message("Sent", "a@x.com"), &b));
		assert!(is_outbound(&message("INBOX", "me@x.com"), &b));
		assert!(!is_outbound(&message("INBOX", "a@x.com"), &b));
	}

	#[test]
	fn message_items_keep_the_typescript_field_order() {
		let item = message_item(
			&message("Junk", "a@x.com"),
			&mailbox(),
			Some(&content()),
			"thr_1",
		);
		let value = serde_json::to_value(&item).unwrap();
		let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
		assert_eq!(
			keys,
			vec![
				"id",
				"mailboxId",
				"organizationId",
				"fromEmail",
				"fromName",
				"toEmails",
				"ccEmails",
				"bccEmails",
				"replyTo",
				"subject",
				"textBody",
				"htmlBody",
				"snippet",
				"size",
				"status",
				"isRead",
				"isStarred",
				"isSpam",
				"spamScore",
				"messageId",
				"threadId",
				"inReplyTo",
				"references",
				"headers",
				"date",
				"createdAt",
				"attachments"
			]
		);
		assert_eq!(value["status"], "spam");
		assert_eq!(value["snippet"], json!(null));
		assert_eq!(value["createdAt"], "2023-11-14T22:13:20.123Z");
		assert_eq!(
			value["attachments"][0]["createdAt"],
			"2023-11-14T22:13:20.123Z"
		);
		assert_eq!(value["attachments"][0]["storagePath"], "");
	}

	#[test]
	fn thread_message_items_pick_the_direction_shape() {
		let sent = SendStatus {
			id: "log_1".into(),
			status: "delivered".into(),
			error_message: None,
		};
		let out = thread_message_item(
			&message("Sent", "me@x.com"),
			&mailbox(),
			Some(&content()),
			"thr_1",
			Some(&sent),
		);
		let value = serde_json::to_value(&out).unwrap();
		assert_eq!(value["direction"], "outbound");
		assert_eq!(value["inboundEmailId"], json!(null));
		assert_eq!(value["emailLogId"], "log_1");
		assert_eq!(value["email"]["status"], "delivered");
		assert!(value["email"]["attachments"][0].get("createdAt").is_none());

		let inbound = thread_message_item(
			&message("INBOX", "a@x.com"),
			&mailbox(),
			None,
			"thr_1",
			None,
		);
		let value = serde_json::to_value(&inbound).unwrap();
		assert_eq!(value["direction"], "inbound");
		assert_eq!(value["inboundEmailId"], value["id"]);
		assert_eq!(value["email"]["isRead"], true);
	}

	#[test]
	fn thread_items_resolve_labels_and_trash_time() {
		let m = message("Trash", "a@x.com");
		let thread = ThreadSummary {
			id: "thr_1".into(),
			root: "<m@x>".into(),
			mailbox_id: "mbx_1".into(),
			subject: None,
			last_message_preview: None,
			last_message_at: m.received_at,
			created_at: m.received_at,
			status: ThreadStatus::Trash,
			message_count: 1,
			participants: vec![],
			is_read: true,
			is_starred: false,
			is_important: false,
			is_pinned: false,
			label_ids: vec!["lbl_a".into(), "lbl_gone".into()],
			messages: vec![m],
		};
		let mut labels = HashMap::new();
		labels.insert(
			"lbl_a".to_string(),
			LabelRef {
				id: "lbl_a".into(),
				name: "A".into(),
				color: "red".into(),
			},
		);
		let item = thread_item(&thread, &mailbox(), &labels);
		assert_eq!(item.labels.len(), 1);
		assert_eq!(item.deleted_at.as_deref(), Some("2023-11-14T22:13:20.123Z"));
		assert_eq!(item.pinned_at, None);
	}
}
