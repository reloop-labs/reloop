//! `events.ts`: mail events from Dovecot (`reloop-events.lua`). Dovecot holds
//! the mail; this turns its changes into what the rest of Reloop reacts to:
//!
//! - delivery (`message_new`): a metadata-only receipt row in `inbound_email`
//!   (billing, admin and domain stats count these), the
//!   `inbox.inbound_received` bus event (webhooks, automations, credits), a
//!   WebSocket push to the dashboard and the deliverability-tester forward;
//! - flag changes: `message_updated` on the WebSocket;
//! - moves, deletes and folder changes: `mailbox_changed`, so open views
//!   refetch.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use reloop_service::{ApiError, ApiResult, bus::events::INBOUND_EMAIL_RECEIVED};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::types::Json;

use super::{
	access::{MailboxRow, mailbox_by_email},
	content::{fetch_source, get_contents},
	ids::{to_message_id, to_thread_id},
	message_index::{IndexedMessage, folder, invalidate_index, load_index},
	serialize::{message_item, thread_item},
	threads::find_thread,
};
use crate::{
	de::present, deliverability_tester::maybe_forward_to_deliverability_tester, state::AppState,
};

/// `MailEvent`. Dovecot also sends from, subject, snippet and more; they are
/// ignored. Limits (`maxLength`, `maxItems`) are checked by the route.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct MailEvent {
	#[serde(rename = "type")]
	pub kind: String,
	#[serde(default, deserialize_with = "present")]
	pub mailbox: Option<String>,
	#[serde(default, deserialize_with = "present")]
	pub uid: Option<f64>,
	#[serde(default, deserialize_with = "present")]
	pub uid_validity: Option<f64>,
	#[serde(default, deserialize_with = "present")]
	pub message_id: Option<String>,
	#[serde(default, deserialize_with = "present")]
	pub flags: Option<Vec<String>>,
	#[serde(default, deserialize_with = "present")]
	pub keywords: Option<Vec<String>>,
}

/// `MailEventBatch`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct MailEventBatch {
	pub user: String,
	pub events: Vec<MailEvent>,
}

/// The `inbox.inbound_received` payload (`undefined` fields left out).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InboundEmailReceived {
	pub inbound_email_id: String,
	pub mailbox_id: String,
	pub organization_id: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub message_id: Option<String>,
	pub from_email: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub cc_emails: Option<Vec<String>>,
	pub subject: String,
	pub thread_id: String,
	pub has_attachments: bool,
	pub is_spam: bool,
}

/// `findIndexed`: the message an event names (folder and UID).
fn find_indexed<'a>(index: &'a [IndexedMessage], event: &MailEvent) -> Option<&'a IndexedMessage> {
	index.iter().find(|m| {
		event.mailbox.as_deref() == Some(m.folder.as_str()) && event.uid == Some(f64::from(m.uid))
	})
}

/// `date` as drizzle wrote it (`toISOString()`, millisecond precision).
fn timestamp(date: &DateTime<Utc>) -> chrono::NaiveDateTime {
	DateTime::<Utc>::from_timestamp_millis(date.timestamp_millis())
		.unwrap_or(*date)
		.naive_utc()
}

/// The receipt row; `true` when it was inserted (not a repeat).
async fn insert_receipt(
	state: &AppState,
	mailbox: &MailboxRow,
	message: &IndexedMessage,
	id: &str,
	is_spam: bool,
	spam_score: Option<f64>,
) -> ApiResult<bool> {
	let h = &message.headers;
	let snippet = Some(crate::js::slice16(&h.snippet, 300).to_string()).filter(|s| !s.is_empty());
	let inserted: Option<(String,)> = sqlx::query_as(
		"INSERT INTO inbound_email (id, mailbox_id, organization_id, from_email, from_name, \
		 to_emails, cc_emails, subject, snippet, size, status, is_spam, spam_score, message_id, \
		 in_reply_to, \"references\", date) \
		 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::inbound_email_status, $12, \
		 $13::real, $14, $15, $16, $17) \
		 ON CONFLICT DO NOTHING RETURNING id",
	)
	.bind(id)
	.bind(&mailbox.id)
	.bind(&mailbox.organization_id)
	.bind(
		h.from
			.as_ref()
			.map(|f| f.address.clone())
			.unwrap_or_default(),
	)
	.bind(h.from.as_ref().and_then(|f| f.name.clone()))
	.bind(h.to.iter().map(|a| a.address.clone()).collect::<Vec<_>>())
	.bind(Json(
		h.cc.iter().map(|a| a.address.clone()).collect::<Vec<_>>(),
	))
	.bind(&h.subject)
	.bind(snippet)
	.bind(message.size)
	.bind(if is_spam { "spam" } else { "received" })
	.bind(is_spam)
	.bind(spam_score)
	.bind(&h.message_id)
	.bind(&h.in_reply_to)
	.bind(Json(&h.references))
	.bind(h.date.as_ref().map(timestamp))
	.fetch_optional(&state.db)
	.await
	.map_err(ApiError::internal)?;
	Ok(inserted.is_some())
}

/// `onDelivered`.
async fn on_delivered(
	state: &AppState,
	mailbox: &MailboxRow,
	message: &IndexedMessage,
) -> ApiResult<()> {
	let id = to_message_id(&mailbox.id, &message.guid);
	let thread_id = to_thread_id(&mailbox.id, &message.root);
	let is_spam = message.folder == folder::SPAM;
	let mut contents = get_contents(
		&state.mailstore,
		&mailbox.email,
		std::slice::from_ref(&message.guid),
	)
	.await?;
	let content = contents.remove(&message.guid);
	let h = &message.headers;

	// Receipt only: the message itself stays in Dovecot. Idempotent, so a
	// repeated event never double-counts or re-fires webhooks.
	let spam_score = content.as_ref().and_then(|c| c.spam_score);
	if !insert_receipt(state, mailbox, message, &id, is_spam, spam_score).await? {
		return Ok(());
	}

	let payload = InboundEmailReceived {
		inbound_email_id: id.clone(),
		mailbox_id: mailbox.id.clone(),
		organization_id: mailbox.organization_id.clone(),
		message_id: h.message_id.clone(),
		from_email: h
			.from
			.as_ref()
			.map(|f| f.address.clone())
			.unwrap_or_default(),
		from_name: h.from.as_ref().and_then(|f| f.name.clone()),
		to_emails: h.to.iter().map(|a| a.address.clone()).collect(),
		cc_emails: (!h.cc.is_empty()).then(|| h.cc.iter().map(|a| a.address.clone()).collect()),
		subject: h.subject.clone().unwrap_or_default(),
		thread_id: thread_id.clone(),
		has_attachments: content.as_ref().is_some_and(|c| !c.attachments.is_empty()),
		is_spam,
	};
	state
		.bus
		.publish(INBOUND_EMAIL_RECEIVED, &payload)
		.await
		.map_err(ApiError::from)?;

	let broadcast = async {
		let thread =
			find_thread(&state.mailstore, &mailbox.id, &mailbox.email, &message.root).await?;
		let labels = match thread {
			Some(_) => super::serialize::labels_for(&state.db, &mailbox.id).await?,
			None => HashMap::new(),
		};
		state.rooms.broadcast_to_org(
			&mailbox.organization_id,
			&json!({
				"type": "inbound_email_received",
				"data": {
					"email": message_item(message, mailbox, content.as_ref(), &thread_id),
					"thread": thread.as_ref().map(|t| thread_item(t, mailbox, &labels)),
					"mailboxId": mailbox.id,
					"threadId": thread_id,
				},
			}),
			Some(&mailbox.id),
		);
		ApiResult::Ok(())
	};
	if let Err(error) = broadcast.await {
		tracing::warn!(error = %error, "inbox: Failed to broadcast delivery");
	}

	let delivered_to = content
		.as_ref()
		.and_then(|c| c.headers.get("delivered-to"))
		.and_then(|v| v.as_str())
		.filter(|v| !v.is_empty())
		.map(str::to_string);
	let recipients: Vec<String> =
		h.to.iter()
			.chain(&h.cc)
			.map(|a| a.address.clone())
			.chain(delivered_to)
			.collect();
	// Not awaited, as in TS (`void fetchSource(...).then(...)`).
	let state = state.clone();
	let email = mailbox.email.clone();
	let guid = message.guid.clone();
	tokio::spawn(async move {
		match fetch_source(&state.mailstore, &email, &guid).await {
			Ok(Some(raw)) if !raw.is_empty() => {
				maybe_forward_to_deliverability_tester(&state, &raw, &recipients).await;
			}
			Ok(_) => {}
			Err(error) => {
				tracing::warn!(error = %error, "inbox: Deliverability tester forward failed");
			}
		}
	});
	Ok(())
}

/// The batch split as `handleMailEvents` splits it: deliveries, flag
/// changes, and whether anything structural happened.
fn classify(events: &[MailEvent]) -> (Vec<&MailEvent>, Vec<&MailEvent>, bool) {
	let delivered = events.iter().filter(|e| e.kind == "message_new").collect();
	let flagged = events
		.iter()
		.filter(|e| e.kind == "flags_set" || e.kind == "flags_clear")
		.collect();
	let structural = events.iter().any(|e| {
		matches!(
			e.kind.as_str(),
			"message_append"
				| "message_expunge"
				| "mailbox_create"
				| "mailbox_delete"
				| "mailbox_rename"
		)
	});
	(delivered, flagged, structural)
}

/// `handleMailEvents`. The route logs a failure and still answers 204.
pub async fn handle_mail_events(state: &AppState, batch: &MailEventBatch) -> ApiResult<()> {
	let Some(mailbox) = mailbox_by_email(&state.db, &batch.user).await? else {
		return Ok(());
	};
	invalidate_index(&state.mailstore, &mailbox.email);

	let (delivered, flagged, structural) = classify(&batch.events);

	if !delivered.is_empty() || !flagged.is_empty() {
		let index = load_index(&state.mailstore, &mailbox.email).await?;
		for event in delivered {
			if let Some(message) = find_indexed(&index, event) {
				on_delivered(state, &mailbox, message).await?;
			}
		}
		for event in flagged {
			let Some(message) = find_indexed(&index, event) else {
				continue;
			};
			state.rooms.broadcast_to_org(
				&mailbox.organization_id,
				&json!({
					"type": "message_updated",
					"data": {
						"id": to_message_id(&mailbox.id, &message.guid),
						"threadId": to_thread_id(&mailbox.id, &message.root),
						"isRead": message.has_flag("\\Seen"),
						"isStarred": message.has_flag("\\Flagged"),
					},
				}),
				Some(&mailbox.id),
			);
		}
	}

	if structural {
		state.rooms.broadcast_to_org(
			&mailbox.organization_id,
			&json!({ "type": "mailbox_changed", "data": { "mailboxId": mailbox.id } }),
			Some(&mailbox.id),
		);
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::mailstore::message_index::MessageHeaders;

	fn event(json: serde_json::Value) -> MailEvent {
		serde_json::from_value(json).unwrap()
	}

	#[test]
	fn events_ignore_extra_fields_and_reject_null() {
		let e = event(json!({ "type": "message_new", "mailbox": "INBOX", "uid": 7, "from": "x" }));
		assert_eq!(e.kind, "message_new");
		assert_eq!(e.uid, Some(7.0));
		assert!(serde_json::from_value::<MailEvent>(json!({ "type": "x", "uid": null })).is_err());
	}

	#[test]
	fn batches_split_like_handle_mail_events() {
		let events = vec![
			event(json!({ "type": "message_new" })),
			event(json!({ "type": "flags_set" })),
			event(json!({ "type": "flags_clear" })),
			event(json!({ "type": "message_read" })),
		];
		let (delivered, flagged, structural) = classify(&events);
		assert_eq!((delivered.len(), flagged.len(), structural), (1, 2, false));
		let (_, _, structural) = classify(&[event(json!({ "type": "mailbox_rename" }))]);
		assert!(structural);
	}

	#[test]
	fn events_find_messages_by_folder_and_uid() {
		let m = IndexedMessage {
			headers: MessageHeaders {
				message_id: None,
				in_reply_to: None,
				references: vec![],
				subject: None,
				from: None,
				to: vec![],
				cc: vec![],
				date: None,
				snippet: String::new(),
			},
			guid: "g".into(),
			folder: "INBOX".into(),
			uid: 7,
			flags: vec![],
			received_at: Utc::now(),
			size: 0,
			root: "guid:g".into(),
		};
		let index = vec![m];
		let hit = event(json!({ "type": "message_new", "mailbox": "INBOX", "uid": 7 }));
		let miss = event(json!({ "type": "message_new", "mailbox": "Junk", "uid": 7 }));
		let no_folder = event(json!({ "type": "message_new", "uid": 7 }));
		assert!(find_indexed(&index, &hit).is_some());
		assert!(find_indexed(&index, &miss).is_none());
		assert!(find_indexed(&index, &no_folder).is_none());
	}

	#[test]
	fn bus_payload_leaves_out_undefined_fields() {
		let payload = InboundEmailReceived {
			inbound_email_id: "inb_1".into(),
			mailbox_id: "mbx_1".into(),
			organization_id: "org".into(),
			message_id: None,
			from_email: "a@x.com".into(),
			from_name: None,
			to_emails: vec!["b@x.com".into()],
			cc_emails: None,
			subject: String::new(),
			thread_id: "thr_1".into(),
			has_attachments: false,
			is_spam: false,
		};
		assert_eq!(
			serde_json::to_string(&payload).unwrap(),
			r#"{"inboundEmailId":"inb_1","mailboxId":"mbx_1","organizationId":"org","fromEmail":"a@x.com","toEmails":["b@x.com"],"subject":"","threadId":"thr_1","hasAttachments":false,"isSpam":false}"#
		);
	}
}
