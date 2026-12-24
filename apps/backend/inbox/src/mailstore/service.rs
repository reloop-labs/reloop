//! `service.ts`: what the inbox routes call. Every function takes the
//! caller's organization and API key scope and checks them before reading or
//! changing mail. Routes check the scope first and pass
//! [`crate::scope::UNRESTRICTED`], as the TS controllers did.

use std::{
	collections::{HashMap, HashSet},
	sync::{Arc, LazyLock},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use futures_util::future::try_join_all;
use regex::Regex;
use reloop_service::ApiResult;
use serde::Serialize;

use super::{
	access::{MailboxRow, list_mailboxes, resolve_message, resolve_thread},
	content::{AttachmentContent, MessageContent, fetch_source, get_attachment, get_contents},
	ids::{parse_attachment_id, parse_message_id, to_attachment_id, to_message_id, to_thread_id},
	message_index::{IndexedMessage, folder, invalidate_index, load_index},
	mime::{ParseOptions, simple_parser},
	serialize::{
		LabelRef, MessageItem, ThreadItem, ThreadMessageItem, is_outbound, labels_for,
		message_item, send_statuses, thread_item, thread_message_item,
	},
	threads::{
		ThreadAction, ThreadListOptions, ThreadSummary, add_flags, apply_thread_action,
		delete_thread, expunge_messages, filter_threads, find_thread, label_keyword, load_threads,
		move_messages, remove_flags, thread_order,
	},
};
use crate::{errors, js::trim, scope::MailboxScope, state::AppState};

/// JS `array.slice(start, end)`.
fn js_slice<T>(items: Vec<T>, start: i64, end: i64) -> Vec<T> {
	let len = items.len() as i64;
	let clamp = |i: i64| if i < 0 { (len + i).max(0) } else { i.min(len) };
	let (start, end) = (clamp(start), clamp(end));
	if end <= start {
		return Vec::new();
	}
	items
		.into_iter()
		.skip(start as usize)
		.take((end - start) as usize)
		.collect()
}

/// A thread with its mailbox and labels, while `listThreads` sorts.
type ListedThread = (
	ThreadSummary,
	Arc<MailboxRow>,
	Arc<HashMap<String, LabelRef>>,
);

// ─── Threads ─────────────────────────────────────────────────────────

/// `listThreads`: the threads of the given mailboxes (`None`: every mailbox of
/// the organization), filtered, sorted pinned first then newest, and paged
/// with JS `slice(offset, offset + limit)` semantics.
pub async fn list_threads(
	state: &AppState,
	organization_id: &str,
	mailbox_ids: Option<&[String]>,
	options: &ThreadListOptions,
	limit: i64,
	offset: i64,
) -> ApiResult<Vec<ThreadItem>> {
	let boxes = list_mailboxes(&state.db, organization_id, mailbox_ids).await?;
	let per_box = try_join_all(boxes.into_iter().map(|b| async move {
		let (threads, labels) = tokio::try_join!(
			load_threads(&state.mailstore, &b.id, &b.email),
			labels_for(&state.db, &b.id),
		)?;
		let b = Arc::new(b);
		let labels = Arc::new(labels);
		ApiResult::Ok(
			filter_threads(threads, options)
				.into_iter()
				.map(|t| (t, b.clone(), labels.clone()))
				.collect::<Vec<_>>(),
		)
	}))
	.await?;
	let mut all: Vec<ListedThread> = per_box.into_iter().flatten().collect();
	all.sort_by(|a, b| thread_order(&a.0, &b.0));
	Ok(js_slice(all, offset, offset + limit)
		.iter()
		.map(|(t, b, labels)| thread_item(t, b, labels))
		.collect())
}

/// `loadThread`: a thread id, or a message id that stands for its
/// conversation.
async fn load_thread(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	id: &str,
) -> ApiResult<(MailboxRow, ThreadSummary)> {
	let store = &state.mailstore;
	if let Some((mailbox, root)) = resolve_thread(&state.db, organization_id, id, scope).await?
		&& let Some(thread) = find_thread(store, &mailbox.id, &mailbox.email, &root).await?
	{
		return Ok((mailbox, thread));
	}
	if let Some((mailbox, guid)) = resolve_message(&state.db, organization_id, id, scope).await? {
		let index = load_index(store, &mailbox.email).await?;
		if let Some(message) = index.iter().find(|m| m.guid == guid)
			&& let Some(thread) =
				find_thread(store, &mailbox.id, &mailbox.email, &message.root).await?
		{
			return Ok((mailbox, thread));
		}
	}
	Err(errors::thread_not_found(id))
}

/// `getThread`'s result: `{ ...threadItem, messages }`.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadDetail {
	pub thread: ThreadItem,
	pub messages: Vec<ThreadMessageItem>,
}

/// `requireThread`: 404 (`thread_not_found`) unless the conversation exists
/// in the organization. `id` is a thread id, or a message id standing for
/// its conversation.
pub async fn require_thread(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	id: &str,
) -> ApiResult<()> {
	load_thread(state, organization_id, scope, id).await?;
	Ok(())
}

/// `getThread`.
pub async fn get_thread(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	id: &str,
) -> ApiResult<ThreadDetail> {
	let (mailbox, thread) = load_thread(state, organization_id, scope, id).await?;
	let guids: Vec<String> = thread.messages.iter().map(|m| m.guid.clone()).collect();
	let message_ids: Vec<String> = thread
		.messages
		.iter()
		.map(|m| m.headers.message_id.clone().unwrap_or_default())
		.collect();
	let (contents, labels, statuses) = tokio::try_join!(
		get_contents(&state.mailstore, &mailbox.email, &guids),
		labels_for(&state.db, &mailbox.id),
		send_statuses(&state.db, organization_id, &message_ids),
	)?;
	Ok(ThreadDetail {
		thread: thread_item(&thread, &mailbox, &labels),
		messages: thread
			.messages
			.iter()
			.map(|m| {
				thread_message_item(
					m,
					&mailbox,
					contents.get(&m.guid),
					&thread.id,
					m.headers
						.message_id
						.as_ref()
						.filter(|id| !id.is_empty())
						.and_then(|id| statuses.get(id)),
				)
			})
			.collect(),
	})
}

/// `ThreadPatch["status"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ThreadPatchStatus {
	Active,
	Archived,
	Closed,
	Trash,
}

impl ThreadPatchStatus {
	/// `STATUS_ACTION`.
	fn action(self) -> ThreadAction {
		match self {
			Self::Active => ThreadAction::Restore,
			Self::Archived => ThreadAction::Archive,
			Self::Closed => ThreadAction::Close,
			Self::Trash => ThreadAction::Trash,
		}
	}
}

/// `ThreadPatch`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadPatch {
	pub is_read: Option<bool>,
	pub is_starred: Option<bool>,
	pub is_important: Option<bool>,
	pub is_pinned: Option<bool>,
	pub status: Option<ThreadPatchStatus>,
}

/// The thread actions a patch stands for, in order.
fn patch_actions(current: super::threads::ThreadStatus, patch: &ThreadPatch) -> Vec<ThreadAction> {
	let mut actions = Vec::new();
	if let Some(v) = patch.is_read {
		actions.push(if v {
			ThreadAction::Read
		} else {
			ThreadAction::Unread
		});
	}
	if let Some(v) = patch.is_starred {
		actions.push(if v {
			ThreadAction::Star
		} else {
			ThreadAction::Unstar
		});
	}
	if let Some(v) = patch.is_important {
		actions.push(if v {
			ThreadAction::Important
		} else {
			ThreadAction::Unimportant
		});
	}
	if let Some(v) = patch.is_pinned {
		actions.push(if v {
			ThreadAction::Pin
		} else {
			ThreadAction::Unpin
		});
	}
	if let Some(status) = patch.status {
		if current == super::threads::ThreadStatus::Closed && status != ThreadPatchStatus::Closed {
			actions.push(ThreadAction::Reopen);
		}
		actions.push(status.action());
	}
	actions
}

/// `updateThread`: each change as a thread action, on fresh UIDs.
pub async fn update_thread(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	id: &str,
	patch: &ThreadPatch,
) -> ApiResult<()> {
	let (mailbox, thread) = load_thread(state, organization_id, scope, id).await?;
	for action in patch_actions(thread.status, patch) {
		// Each action works on fresh UIDs: a move changes them.
		let current = find_thread(&state.mailstore, &mailbox.id, &mailbox.email, &thread.root)
			.await?
			.unwrap_or_else(|| thread.clone());
		apply_thread_action(&state.mailstore, &mailbox.email, &current, action).await?;
	}
	Ok(())
}

/// `threadAction`.
pub async fn thread_action(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	id: &str,
	action: ThreadAction,
) -> ApiResult<()> {
	let (mailbox, thread) = load_thread(state, organization_id, scope, id).await?;
	apply_thread_action(&state.mailstore, &mailbox.email, &thread, action).await
}

/// `threadAction` on many threads at once; returns the ids that were found
/// (unknown ids are skipped). Every thread is resolved before anything
/// changes, so the mailbox index is built once instead of once per id, and
/// each mailbox gets one set of doveadm calls instead of one per thread: a
/// batch no longer emits a `mailbox_changed` burst per thread.
pub async fn batch_thread_action(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	ids: &[String],
	action: ThreadAction,
) -> ApiResult<Vec<String>> {
	let mut found_ids = Vec::new();
	let mut resolved = Vec::new();
	for id in ids {
		match load_thread(state, organization_id, scope, id).await {
			Ok(found) => {
				found_ids.push(id.clone());
				resolved.push(found);
			}
			Err(error) if error.status == 404 => {}
			Err(error) => return Err(error),
		}
	}
	for (mailbox, threads) in batch_groups(resolved, action) {
		for thread in &threads {
			apply_thread_action(&state.mailstore, &mailbox.email, thread, action).await?;
		}
	}
	Ok(found_ids)
}

/// Groups resolved threads by mailbox (first-seen order), drops repeats of
/// the same conversation, and merges each mailbox's threads into one so a
/// single set of doveadm calls covers them. Star flags each conversation's
/// latest message, so its threads stay separate.
fn batch_groups(
	resolved: Vec<(MailboxRow, ThreadSummary)>,
	action: ThreadAction,
) -> Vec<(MailboxRow, Vec<ThreadSummary>)> {
	let mut groups: Vec<(MailboxRow, Vec<ThreadSummary>)> = Vec::new();
	for (mailbox, thread) in resolved {
		let at = match groups.iter().position(|(m, _)| m.id == mailbox.id) {
			Some(at) => at,
			None => {
				groups.push((mailbox, Vec::new()));
				groups.len() - 1
			}
		};
		let threads = &mut groups[at].1;
		if !threads.iter().any(|t| t.id == thread.id) {
			threads.push(thread);
		}
	}
	if action == ThreadAction::Star {
		return groups;
	}
	groups
		.into_iter()
		.map(|(mailbox, threads)| {
			let mut iter = threads.into_iter();
			let mut merged = iter.next().expect("a group holds at least one thread");
			for thread in iter {
				merged.messages.extend(thread.messages);
			}
			(mailbox, vec![merged])
		})
		.collect()
}

/// `removeThread`.
pub async fn remove_thread(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	id: &str,
) -> ApiResult<()> {
	let (mailbox, thread) = load_thread(state, organization_id, scope, id).await?;
	delete_thread(&state.mailstore, &mailbox.email, &thread).await
}

/// `setThreadLabel`: adds (`assigned`) or removes the label's keyword on
/// every message of the thread.
pub async fn set_thread_label(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	thread_id: &str,
	label_id: &str,
	assigned: bool,
) -> ApiResult<(MailboxRow, ThreadSummary)> {
	let (mailbox, thread) = load_thread(state, organization_id, scope, thread_id).await?;
	let keyword = label_keyword(label_id);
	if assigned {
		add_flags(
			&state.mailstore,
			&mailbox.email,
			&thread.messages,
			&[&keyword],
		)
		.await?;
	} else {
		remove_flags(
			&state.mailstore,
			&mailbox.email,
			&thread.messages,
			&[&keyword],
		)
		.await?;
	}
	Ok((mailbox, thread))
}

/// `threadIdsWithLabel`: thread ids in a mailbox carrying a label.
pub async fn thread_ids_with_label(
	state: &AppState,
	mailbox: &MailboxRow,
	label_id: &str,
) -> ApiResult<Vec<String>> {
	let threads = load_threads(&state.mailstore, &mailbox.id, &mailbox.email).await?;
	Ok(threads
		.into_iter()
		.filter(|t| t.label_ids.iter().any(|l| l == label_id))
		.map(|t| t.id)
		.collect())
}

/// `threadLabelIds`: label ids on one thread.
pub async fn thread_label_ids(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	thread_id: &str,
) -> ApiResult<(MailboxRow, Vec<String>)> {
	let (mailbox, thread) = load_thread(state, organization_id, scope, thread_id).await?;
	Ok((mailbox, thread.label_ids))
}

/// `clearLabel`: removes a deleted label's keyword from every message
/// carrying it.
pub async fn clear_label(state: &AppState, mailbox: &MailboxRow, label_id: &str) -> ApiResult<()> {
	let keyword = label_keyword(label_id);
	let index = load_index(&state.mailstore, &mailbox.email).await?;
	let tagged: Vec<IndexedMessage> = index
		.iter()
		.filter(|m| m.has_flag(&keyword))
		.cloned()
		.collect();
	if !tagged.is_empty() {
		remove_flags(&state.mailstore, &mailbox.email, &tagged, &[&keyword]).await?;
	}
	Ok(())
}

// ─── Messages ────────────────────────────────────────────────────────

/// `listMessages` options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListMessagesOptions {
	pub q: Option<String>,
	pub is_spam: Option<bool>,
	/// `slice(offset, offset + limit)`'s bounds, already truncated.
	pub start: i64,
	pub end: i64,
}

/// The `q` filter of `listMessages` (`q` already trimmed and lowercased).
fn message_matches(m: &IndexedMessage, q: &str) -> bool {
	q.is_empty()
		|| m.headers
			.subject
			.as_ref()
			.is_some_and(|s| s.to_lowercase().contains(q))
		|| m.headers.snippet.to_lowercase().contains(q)
		|| m.headers.from.as_ref().is_some_and(|f| {
			f.address.contains(q)
				|| f.name
					.as_ref()
					.is_some_and(|n| n.to_lowercase().contains(q))
		})
}

/// `listMessages`: incoming messages (not Sent or Drafts), newest first.
pub async fn list_messages(
	state: &AppState,
	organization_id: &str,
	mailbox_ids: Option<&[String]>,
	options: &ListMessagesOptions,
) -> ApiResult<Vec<MessageItem>> {
	let boxes = list_mailboxes(&state.db, organization_id, mailbox_ids).await?;
	let q = options
		.q
		.as_deref()
		.map(|q| trim(q).to_lowercase())
		.unwrap_or_default();
	let per_box = try_join_all(boxes.into_iter().map(|b| {
		let q = q.as_str();
		async move {
			let index = load_index(&state.mailstore, &b.email).await?;
			let b = Arc::new(b);
			ApiResult::Ok(
				index
					.iter()
					.filter(|m| m.folder != folder::SENT && m.folder != folder::DRAFTS)
					.filter(|m| {
						options
							.is_spam
							.is_none_or(|spam| (m.folder == folder::SPAM) == spam)
					})
					.filter(|m| message_matches(m, q))
					.map(|m| (m.clone(), b.clone()))
					.collect::<Vec<_>>(),
			)
		}
	}))
	.await?;
	let mut candidates: Vec<(IndexedMessage, Arc<MailboxRow>)> =
		per_box.into_iter().flatten().collect();
	candidates.sort_by(|a, b| {
		b.0.received_at
			.timestamp_millis()
			.cmp(&a.0.received_at.timestamp_millis())
	});
	let candidates = js_slice(candidates, options.start, options.end);
	render_messages(state, &candidates).await
}

/// `renderMessages`.
async fn render_messages(
	state: &AppState,
	items: &[(IndexedMessage, Arc<MailboxRow>)],
) -> ApiResult<Vec<MessageItem>> {
	let mut by_box: Vec<(Arc<MailboxRow>, Vec<String>)> = Vec::new();
	for (m, b) in items {
		match by_box.iter_mut().find(|(x, _)| x.id == b.id) {
			Some((_, guids)) => guids.push(m.guid.clone()),
			None => by_box.push((b.clone(), vec![m.guid.clone()])),
		}
	}
	let contents: HashMap<String, HashMap<String, MessageContent>> =
		try_join_all(by_box.iter().map(|(b, guids)| async move {
			let contents = get_contents(&state.mailstore, &b.email, guids).await?;
			ApiResult::Ok((b.id.clone(), contents))
		}))
		.await?
		.into_iter()
		.collect();
	Ok(items
		.iter()
		.map(|(m, b)| {
			message_item(
				m,
				b,
				contents.get(&b.id).and_then(|c| c.get(&m.guid)),
				&to_thread_id(&b.id, &m.root),
			)
		})
		.collect())
}

/// `loadMessage`: locates a message; with several copies, prefers one
/// outside Trash.
async fn load_message(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	id: &str,
) -> ApiResult<(MailboxRow, IndexedMessage, Vec<IndexedMessage>)> {
	if let Some((mailbox, guid)) = resolve_message(&state.db, organization_id, id, scope).await? {
		let copies: Vec<IndexedMessage> = load_index(&state.mailstore, &mailbox.email)
			.await?
			.iter()
			.filter(|m| m.guid == guid)
			.cloned()
			.collect();
		let message = copies
			.iter()
			.find(|m| m.folder != folder::TRASH)
			.or(copies.first())
			.cloned();
		if let Some(message) = message {
			return Ok((mailbox, message, copies));
		}
	}
	Err(errors::message_not_found(id))
}

/// `getMessage`.
pub async fn get_message(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	id: &str,
) -> ApiResult<MessageItem> {
	let (mailbox, message, _) = load_message(state, organization_id, scope, id).await?;
	render_messages(state, &[(message, Arc::new(mailbox))])
		.await?
		.into_iter()
		.next()
		.ok_or_else(|| errors::message_not_found(id))
}

/// `getMessages`: unknown ids are left out.
pub async fn get_messages(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	ids: &[String],
) -> ApiResult<Vec<MessageItem>> {
	let mut found = Vec::new();
	for id in ids {
		// Unknown IDs are left out of batch results, as before (the TS
		// caught every error here).
		if let Ok((mailbox, message, _)) = load_message(state, organization_id, scope, id).await {
			found.push((message, Arc::new(mailbox)));
		}
	}
	render_messages(state, &found).await
}

/// `getRawMessage`'s result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RawMessage {
	pub id: String,
	pub message_id: Option<String>,
	pub raw: String,
}

/// `getRawMessage`.
pub async fn get_raw_message(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	id: &str,
) -> ApiResult<RawMessage> {
	let (mailbox, message, _) = load_message(state, organization_id, scope, id).await?;
	let Some(raw) = fetch_source(&state.mailstore, &mailbox.email, &message.guid).await? else {
		return Err(errors::message_not_found(id));
	};
	Ok(RawMessage {
		id: id.to_string(),
		message_id: message.headers.message_id,
		raw,
	})
}

/// `AttachmentInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentInfo {
	pub id: String,
	pub filename: String,
	pub content_type: String,
	pub size: i64,
	/// Always `""`.
	pub storage_path: String,
	pub content_disposition: Option<String>,
	pub content_id: Option<String>,
	pub created_at: DateTime<Utc>,
}

/// `attachmentOf`.
async fn attachment_of(
	state: &AppState,
	mailbox: &MailboxRow,
	message: &IndexedMessage,
	attachment_id: &str,
) -> ApiResult<Option<AttachmentInfo>> {
	let Some(r) = parse_attachment_id(attachment_id).filter(|r| r.guid == message.guid) else {
		return Ok(None);
	};
	let contents = get_contents(
		&state.mailstore,
		&mailbox.email,
		std::slice::from_ref(&message.guid),
	)
	.await?;
	let Some(meta) = contents
		.get(&message.guid)
		.and_then(|c| c.attachments.iter().find(|a| a.index == r.index))
	else {
		return Ok(None);
	};
	Ok(Some(AttachmentInfo {
		id: attachment_id.to_string(),
		filename: meta.filename.clone(),
		content_type: meta.content_type.clone(),
		size: meta.size,
		storage_path: String::new(),
		content_disposition: meta.content_disposition.clone(),
		content_id: meta.content_id.clone(),
		created_at: message.received_at,
	}))
}

/// `getMessageAttachmentInfo`: `None` when the message has no such
/// attachment; 404 (`message_not_found`) when the message is unknown.
pub async fn get_message_attachment_info(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	message_id: &str,
	attachment_id: &str,
) -> ApiResult<Option<AttachmentInfo>> {
	let (mailbox, message, _) = load_message(state, organization_id, scope, message_id).await?;
	attachment_of(state, &mailbox, &message, attachment_id).await
}

/// `getThreadAttachmentInfo`: an attachment of any message in a thread, and
/// the owning message's id.
pub async fn get_thread_attachment_info(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	thread_id: &str,
	attachment_id: &str,
) -> ApiResult<Option<(AttachmentInfo, String)>> {
	let Some(r) = parse_attachment_id(attachment_id) else {
		return Ok(None);
	};
	let (mailbox, thread) = load_thread(state, organization_id, scope, thread_id).await?;
	let Some(message) = thread.messages.iter().find(|m| m.guid == r.guid) else {
		return Ok(None);
	};
	Ok(attachment_of(state, &mailbox, message, attachment_id)
		.await?
		.map(|info| (info, to_message_id(&mailbox.id, &message.guid))))
}

/// `getMessageAttachmentContent`.
pub async fn get_message_attachment_content(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	message_id: &str,
	attachment_id: &str,
) -> ApiResult<Option<AttachmentContent>> {
	let r = parse_attachment_id(attachment_id);
	let (mailbox, message, _) = load_message(state, organization_id, scope, message_id).await?;
	let Some(r) = r.filter(|r| r.guid == message.guid) else {
		return Ok(None);
	};
	get_attachment(&state.mailstore, &mailbox.email, &message.guid, r.index).await
}

/// `MessagePatch`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessagePatch {
	pub is_read: Option<bool>,
	pub is_starred: Option<bool>,
	pub is_spam: Option<bool>,
}

/// `updateMessage`: the mailbox and the message as it is afterwards.
pub async fn update_message(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	id: &str,
	patch: &MessagePatch,
) -> ApiResult<(MailboxRow, IndexedMessage)> {
	let store = &state.mailstore;
	let (mailbox, _, copies) = load_message(state, organization_id, scope, id).await?;
	let email = mailbox.email.as_str();
	if let Some(read) = patch.is_read {
		if read {
			add_flags(store, email, &copies, &["\\Seen"]).await?;
		} else {
			remove_flags(store, email, &copies, &["\\Seen"]).await?;
		}
	}
	if let Some(starred) = patch.is_starred {
		if starred {
			add_flags(store, email, &copies, &["\\Flagged"]).await?;
		} else {
			remove_flags(store, email, &copies, &["\\Flagged"]).await?;
		}
	}
	let is_copy = |m: &IndexedMessage| copies.iter().any(|c| c.guid == m.guid);
	if let Some(spam) = patch.is_spam {
		let movable: Vec<IndexedMessage> = load_index(store, email)
			.await?
			.iter()
			.filter(|m| is_copy(m))
			.filter(|m| m.folder != folder::SENT && m.folder != folder::DRAFTS)
			.cloned()
			.collect();
		if spam {
			move_messages(store, email, &movable, folder::SPAM).await?;
		} else {
			let in_spam: Vec<IndexedMessage> = movable
				.into_iter()
				.filter(|m| m.folder == folder::SPAM)
				.collect();
			move_messages(store, email, &in_spam, folder::INBOX).await?;
		}
	}
	let after = load_index(store, email)
		.await?
		.iter()
		.find(|m| is_copy(m))
		.cloned();
	let message = match after {
		Some(m) => m,
		None => copies[0].clone(),
	};
	Ok((mailbox, message))
}

/// `deleteMessage`: expunges every copy.
pub async fn delete_message(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	id: &str,
) -> ApiResult<()> {
	let (mailbox, _, copies) = load_message(state, organization_id, scope, id).await?;
	expunge_messages(&state.mailstore, &mailbox.email, &copies).await
}

// ─── Replies and forwards ────────────────────────────────────────────

/// `ForwardAttachment`: base64 content for the mail service's send API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForwardAttachment {
	pub content: String,
	pub filename: String,
	pub content_type: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub content_id: Option<String>,
}

/// `forwardAttachments(selection)`: `true` = all, `false` = none, or the
/// given `att_` ids. Inline images the HTML references always go along.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForwardSelection {
	All,
	None,
	Ids(Vec<String>),
}

/// `OriginalMessage`: the message a reply or forward is based on.
#[derive(Debug, Clone, PartialEq)]
pub struct OriginalMessage {
	pub mailbox_id: String,
	pub mailbox_email: String,
	pub outbound: bool,
	pub from_email: String,
	pub from_name: Option<String>,
	pub reply_to: Option<String>,
	pub to: Vec<String>,
	pub cc: Vec<String>,
	pub subject: Option<String>,
	pub message_id: Option<String>,
	pub references: Vec<String>,
	pub thread_id: String,
	/// The Date header, else the received time.
	pub date: DateTime<Utc>,
	pub text: Option<String>,
	pub html: Option<String>,
	/// The message's Dovecot GUID, for [`OriginalMessage::forward_attachments`].
	pub guid: String,
}

/// `value.replace(/^<|>$/g, "")`.
fn strip_angle_brackets(value: &str) -> &str {
	let value = value.strip_prefix('<').unwrap_or(value);
	value.strip_suffix('>').unwrap_or(value)
}

/// The `forwardAttachments` selection over a parsed source.
fn select_forward_attachments(
	parsed: &super::mime::ParsedMail,
	guid: &str,
	selection: &ForwardSelection,
) -> Vec<ForwardAttachment> {
	let html = parsed
		.html
		.as_deref()
		.map(str::to_lowercase)
		.unwrap_or_default();
	let chosen: Option<HashSet<&str>> = match selection {
		ForwardSelection::Ids(ids) => Some(ids.iter().map(String::as_str).collect()),
		_ => None,
	};
	parsed
		.attachments
		.iter()
		.enumerate()
		.filter(|(index, part)| {
			let cid = part
				.content_id
				.as_deref()
				.map(|c| strip_angle_brackets(c).to_lowercase());
			if let Some(cid) = cid.filter(|c| !c.is_empty())
				&& html.contains(&format!("cid:{cid}"))
			{
				return true;
			}
			chosen
				.as_ref()
				.is_none_or(|chosen| chosen.contains(to_attachment_id(guid, *index).as_str()))
		})
		.map(|(_, part)| ForwardAttachment {
			content: STANDARD.encode(&part.content),
			filename: part
				.filename
				.clone()
				.filter(|f| !f.is_empty())
				.unwrap_or_else(|| "attachment".into()),
			content_type: if part.content_type.is_empty() {
				"application/octet-stream".into()
			} else {
				part.content_type.clone()
			},
			content_id: part
				.content_id
				.as_deref()
				.filter(|c| !c.is_empty())
				.map(|c| strip_angle_brackets(c).to_string()),
		})
		.collect()
}

impl OriginalMessage {
	/// `forwardAttachments`.
	pub async fn forward_attachments(
		&self,
		state: &AppState,
		selection: &ForwardSelection,
	) -> ApiResult<Vec<ForwardAttachment>> {
		if *selection == ForwardSelection::None {
			return Ok(Vec::new());
		}
		let source = fetch_source(&state.mailstore, &self.mailbox_email, &self.guid).await?;
		let Some(source) = source.filter(|s| !s.is_empty()) else {
			return Ok(Vec::new());
		};
		let parsed = simple_parser(
			source.as_bytes(),
			&ParseOptions {
				keep_cid_links: true,
				..ParseOptions::default()
			},
		);
		Ok(select_forward_attachments(&parsed, &self.guid, selection))
	}
}

/// `originalMessage`: `None` when `id` is not a Dovecot message id (older
/// ids, which the callers resolve from Postgres).
pub async fn original_message(
	state: &AppState,
	organization_id: &str,
	scope: &MailboxScope,
	id: &str,
) -> ApiResult<Option<OriginalMessage>> {
	if parse_message_id(id).is_none() {
		return Ok(None);
	}
	let (mailbox, message, _) = load_message(state, organization_id, scope, id).await?;
	let contents = get_contents(
		&state.mailstore,
		&mailbox.email,
		std::slice::from_ref(&message.guid),
	)
	.await?;
	let content = contents.get(&message.guid);
	let h = &message.headers;
	Ok(Some(OriginalMessage {
		mailbox_id: mailbox.id.clone(),
		mailbox_email: mailbox.email.clone(),
		outbound: is_outbound(&message, &mailbox),
		from_email: h
			.from
			.as_ref()
			.map(|f| f.address.clone())
			.unwrap_or_default(),
		from_name: h.from.as_ref().and_then(|f| f.name.clone()),
		reply_to: content.and_then(|c| c.reply_to.clone()),
		to: h.to.iter().map(|a| a.address.clone()).collect(),
		cc: h.cc.iter().map(|a| a.address.clone()).collect(),
		subject: h.subject.clone(),
		message_id: h.message_id.clone(),
		references: h.references.clone(),
		thread_id: to_thread_id(&mailbox.id, &message.root),
		date: h.date.unwrap_or(message.received_at),
		text: content.and_then(|c| c.text.clone()),
		html: content.and_then(|c| c.html.clone()),
		guid: message.guid.clone(),
	}))
}

// ─── Mailbox lifecycle ───────────────────────────────────────────────

/// `purgeMailbox`: deletes everything Dovecot holds for a mailbox (messages,
/// custom folders, Sieve rules). Run before the mailbox row is deleted, so a
/// later mailbox with the same address (possibly another organization's)
/// starts empty and never inherits the old owner's filters.
pub async fn purge_mailbox(state: &AppState, email: &str) -> ApiResult<()> {
	let store = &state.mailstore;
	let folders = store
		.doveadm(
			"mailboxStatus",
			serde_json::json!({ "user": email, "field": ["messages"], "mailboxMask": ["*"] }),
		)
		.await?;
	for f in &folders {
		let name = super::field(f, "mailbox").unwrap_or("");
		let messages = super::field(f, "messages")
			.and_then(crate::js::number)
			.unwrap_or(f64::NAN);
		if !name.is_empty() && messages > 0.0 {
			store
				.doveadm(
					"expunge",
					serde_json::json!({ "user": email, "query": ["mailbox", name, "all"] }),
				)
				.await?;
		}
	}
	let custom: Vec<&str> = folders
		.iter()
		.map(|f| super::field(f, "mailbox").unwrap_or(""))
		.filter(|name| !name.is_empty() && *name != folder::INBOX)
		.collect();
	if !custom.is_empty() {
		store
			.doveadm(
				"mailboxDelete",
				serde_json::json!({ "user": email, "mailbox": custom, "recursive": true }),
			)
			.await?;
	}
	let scripts = store
		.doveadm("sieveList", serde_json::json!({ "user": email }))
		.await?;
	if !scripts.is_empty() {
		store
			.doveadm("sieveDeactivate", serde_json::json!({ "user": email }))
			.await?;
	}
	for script in &scripts {
		if let Some(name) = super::field(script, "script").filter(|s| !s.is_empty()) {
			store
				.doveadm(
					"sieveDelete",
					serde_json::json!({ "user": email, "scriptname": [name], "ignoreActive": true }),
				)
				.await?;
		}
	}
	invalidate_index(store, email);
	Ok(())
}

// ─── Sent log ────────────────────────────────────────────────────────

/// One `email_log` row for [`sent_thread_links`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentRef {
	pub id: String,
	pub from_email: String,
	pub rfc_message_id: Option<String>,
}

/// A sent message's conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentThreadLink {
	pub thread_id: String,
	pub is_starred: bool,
}

/// `bareAddress`: the address inside `<...>`, else the value; trimmed and
/// lowercased.
fn bare_address(value: &str) -> String {
	static BRACKETED: LazyLock<Regex> =
		LazyLock::new(|| Regex::new("<([^>]+)>").expect("valid regex"));
	let inner = BRACKETED
		.captures(value)
		.and_then(|c| c.get(1))
		.map_or(value, |m| m.as_str());
	trim(inner).to_lowercase()
}

/// `sentThreadLinks`: links email_log rows to their Dovecot conversation
/// through the Message-ID their Sent copy shares. Keyed by email_log id.
pub async fn sent_thread_links(
	state: &AppState,
	organization_id: &str,
	sent: &[SentRef],
) -> ApiResult<HashMap<String, SentThreadLink>> {
	let with_id: Vec<&SentRef> = sent
		.iter()
		.filter(|s| s.rfc_message_id.as_deref().is_some_and(|m| !m.is_empty()))
		.collect();
	if with_id.is_empty() {
		return Ok(HashMap::new());
	}

	let senders: HashSet<String> = with_id
		.iter()
		.map(|s| bare_address(&s.from_email))
		.collect();
	let boxes: Vec<MailboxRow> = list_mailboxes(&state.db, organization_id, None)
		.await?
		.into_iter()
		.filter(|b| senders.contains(&b.email.to_lowercase()))
		.collect();
	let with_id = &with_id;
	let per_box = try_join_all(boxes.iter().map(|b| async move {
		let index = load_index(&state.mailstore, &b.email).await?;
		let mut by_message_id: HashMap<&str, &IndexedMessage> = HashMap::new();
		let mut starred_roots: HashSet<&str> = HashSet::new();
		for m in index.iter() {
			if let Some(message_id) = m.headers.message_id.as_deref()
				&& !message_id.is_empty()
				&& m.folder == folder::SENT
			{
				by_message_id.insert(message_id, m);
			}
			if m.has_flag("\\Flagged") {
				starred_roots.insert(&m.root);
			}
		}
		let mut out = Vec::new();
		for s in with_id {
			if bare_address(&s.from_email) != b.email.to_lowercase() {
				continue;
			}
			let Some(m) = s
				.rfc_message_id
				.as_deref()
				.and_then(|id| by_message_id.get(id))
			else {
				continue;
			};
			out.push((
				s.id.clone(),
				SentThreadLink {
					thread_id: to_thread_id(&b.id, &m.root),
					is_starred: starred_roots.contains(m.root.as_str()),
				},
			));
		}
		ApiResult::Ok(out)
	}))
	.await?;
	Ok(per_box.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::mailstore::mime::ParsedAttachment;

	fn batch_thread(mailbox: &str, root: &str, guids: &[&str]) -> (MailboxRow, ThreadSummary) {
		use super::super::{
			message_index::{MessageHeaders, folder},
			threads::summarize,
		};
		let messages = guids
			.iter()
			.map(|guid| IndexedMessage {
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
				guid: (*guid).into(),
				folder: folder::INBOX.into(),
				uid: 1,
				flags: vec![],
				received_at: DateTime::<Utc>::default(),
				size: 1,
				root: root.into(),
			})
			.collect();
		let row = MailboxRow {
			id: mailbox.into(),
			email: format!("{mailbox}@x.com"),
			organization_id: "org".into(),
			display_name: None,
			status: "active".into(),
		};
		let thread = summarize(mailbox, &row.email, root, messages);
		(row, thread)
	}

	fn guids(thread: &ThreadSummary) -> Vec<&str> {
		thread.messages.iter().map(|m| m.guid.as_str()).collect()
	}

	#[test]
	fn batch_merges_each_mailbox_into_one_change() {
		let groups = batch_groups(
			vec![
				batch_thread("mbx_a", "<1@x>", &["a1", "a2"]),
				batch_thread("mbx_b", "<2@x>", &["b1"]),
				batch_thread("mbx_a", "<3@x>", &["a3"]),
				// The same conversation picked twice (thread id and message id).
				batch_thread("mbx_a", "<1@x>", &["a1", "a2"]),
			],
			ThreadAction::Trash,
		);
		assert_eq!(groups.len(), 2);
		assert_eq!(groups[0].0.id, "mbx_a");
		assert_eq!(groups[0].1.len(), 1);
		assert_eq!(guids(&groups[0].1[0]), vec!["a1", "a2", "a3"]);
		assert_eq!(groups[1].0.id, "mbx_b");
		assert_eq!(guids(&groups[1].1[0]), vec!["b1"]);
	}

	#[test]
	fn batch_star_keeps_conversations_separate() {
		let groups = batch_groups(
			vec![
				batch_thread("mbx_a", "<1@x>", &["a1", "a2"]),
				batch_thread("mbx_a", "<3@x>", &["a3"]),
			],
			ThreadAction::Star,
		);
		assert_eq!(groups.len(), 1);
		assert_eq!(groups[0].1.len(), 2);
		assert_eq!(guids(&groups[0].1[0]), vec!["a1", "a2"]);
		assert_eq!(guids(&groups[0].1[1]), vec!["a3"]);
	}

	#[test]
	fn batch_with_nothing_found_changes_nothing() {
		assert!(batch_groups(Vec::new(), ThreadAction::Trash).is_empty());
	}

	#[test]
	fn js_slice_follows_array_slice() {
		let v = || vec![1, 2, 3, 4, 5];
		assert_eq!(js_slice(v(), 1, 3), vec![2, 3]);
		assert_eq!(js_slice(v(), 0, 100), vec![1, 2, 3, 4, 5]);
		assert_eq!(js_slice(v(), -2, 100), vec![4, 5]);
		assert_eq!(js_slice(v(), 3, 2), Vec::<i32>::new());
		assert_eq!(js_slice(v(), 0, -1), vec![1, 2, 3, 4]);
	}

	#[test]
	fn bare_addresses() {
		assert_eq!(bare_address("Ann <Ann@X.com>"), "ann@x.com");
		assert_eq!(bare_address(" B@x.com "), "b@x.com");
		assert_eq!(bare_address("<>"), "<>");
		assert_eq!(bare_address("<> <X@y>"), "x@y");
	}

	#[test]
	fn patches_become_actions_in_order() {
		use super::super::threads::ThreadStatus;
		let patch = ThreadPatch {
			is_read: Some(true),
			is_pinned: Some(false),
			status: Some(ThreadPatchStatus::Active),
			..ThreadPatch::default()
		};
		assert_eq!(
			patch_actions(ThreadStatus::Closed, &patch),
			vec![
				ThreadAction::Read,
				ThreadAction::Unpin,
				ThreadAction::Reopen,
				ThreadAction::Restore
			]
		);
		assert_eq!(
			patch_actions(
				ThreadStatus::Closed,
				&ThreadPatch {
					status: Some(ThreadPatchStatus::Closed),
					..ThreadPatch::default()
				}
			),
			vec![ThreadAction::Close]
		);
	}

	fn part(content_id: Option<&str>, filename: Option<&str>) -> ParsedAttachment {
		ParsedAttachment {
			filename: filename.map(Into::into),
			content_type: String::new(),
			content_disposition: None,
			content_id: content_id.map(Into::into),
			cid: None,
			checksum: String::new(),
			size: 2,
			content: b"hi".to_vec(),
		}
	}

	#[test]
	fn forward_selection_keeps_inline_images() {
		let parsed = super::super::mime::ParsedMail {
			html: Some("<img src=\"CID:Logo\">".into()),
			attachments: vec![
				part(Some("<logo>"), None),
				part(None, Some("a.pdf")),
				part(None, Some("b.pdf")),
			],
			..Default::default()
		};
		let guid = "0123456789abcdef0123456789abcdef";
		let picked = select_forward_attachments(
			&parsed,
			guid,
			&ForwardSelection::Ids(vec![to_attachment_id(guid, 2)]),
		);
		assert_eq!(picked.len(), 2);
		assert_eq!(picked[0].content_id.as_deref(), Some("logo"));
		assert_eq!(picked[0].filename, "attachment");
		assert_eq!(picked[0].content_type, "application/octet-stream");
		assert_eq!(picked[0].content, "aGk=");
		assert_eq!(picked[1].filename, "b.pdf");
		let json = serde_json::to_value(&picked[1]).unwrap();
		assert!(json.get("content_id").is_none());
		assert_eq!(
			select_forward_attachments(&parsed, guid, &ForwardSelection::All).len(),
			3
		);
	}
}
