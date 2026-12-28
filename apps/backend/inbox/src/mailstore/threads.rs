//! `threads.ts`: conversations over the Dovecot index. A thread is every
//! message sharing a root Message-ID, across folders (so replies in Sent sit
//! with the messages they answer). Its status comes from where its messages
//! are: any in INBOX makes it active, otherwise Archive, Trash, then Junk.

use std::{cmp::Ordering, collections::HashMap};

use chrono::{DateTime, Utc};
use reloop_service::ApiResult;
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::{
	Mailstore,
	ids::to_thread_id,
	message_index::{IndexedMessage, folder, invalidate_index, keyword, load_index},
};
use crate::js::is_ws;

/// `ThreadStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadStatus {
	Active,
	Archived,
	Closed,
	Trash,
	Spam,
}

impl ThreadStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Active => "active",
			Self::Archived => "archived",
			Self::Closed => "closed",
			Self::Trash => "trash",
			Self::Spam => "spam",
		}
	}
}

/// `ThreadSummary`.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadSummary {
	pub id: String,
	pub root: String,
	pub mailbox_id: String,
	pub subject: Option<String>,
	pub last_message_preview: Option<String>,
	pub last_message_at: DateTime<Utc>,
	pub created_at: DateTime<Utc>,
	pub status: ThreadStatus,
	pub message_count: usize,
	pub participants: Vec<String>,
	pub is_read: bool,
	pub is_starred: bool,
	pub is_important: bool,
	pub is_pinned: bool,
	/// Label ids (`lbl_...`) from `$Label_` keywords.
	pub label_ids: Vec<String>,
	/// Oldest first.
	pub messages: Vec<IndexedMessage>,
}

/// `ThreadListOptions["filter"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ThreadFilter {
	Primary,
	Alerts,
	Person,
	Tag,
}

/// `ThreadListOptions`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadListOptions {
	/// `inbox`, `archive`, `archived`, `trash`, `spam`, `sent`, `starred`;
	/// anything else lists every conversation but spam.
	pub folder: Option<String>,
	pub q: Option<String>,
	pub is_pinned: Option<bool>,
	pub filter: Option<ThreadFilter>,
}

/// `ThreadAction`. Deserializes from the TS names (the batch route's
/// `action` takes all but `close` / `reopen`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ThreadAction {
	Archive,
	Unarchive,
	Trash,
	Restore,
	Star,
	Unstar,
	Read,
	Unread,
	Important,
	Unimportant,
	Spam,
	Unspam,
	Pin,
	Unpin,
	Close,
	Reopen,
}

impl ThreadAction {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Archive => "archive",
			Self::Unarchive => "unarchive",
			Self::Trash => "trash",
			Self::Restore => "restore",
			Self::Star => "star",
			Self::Unstar => "unstar",
			Self::Read => "read",
			Self::Unread => "unread",
			Self::Important => "important",
			Self::Unimportant => "unimportant",
			Self::Spam => "spam",
			Self::Unspam => "unspam",
			Self::Pin => "pin",
			Self::Unpin => "unpin",
			Self::Close => "close",
			Self::Reopen => "reopen",
		}
	}
}

/// `labelKeyword`: `lbl_abc` → `$Label_abc`.
pub fn label_keyword(label_id: &str) -> String {
	format!(
		"{}{}",
		keyword::LABEL_PREFIX,
		label_id.strip_prefix("lbl_").unwrap_or(label_id)
	)
}

fn has(m: &IndexedMessage, flag: &str) -> bool {
	m.has_flag(flag)
}

/// `isOutgoing`: in Sent or Drafts.
fn is_outgoing(m: &IndexedMessage) -> bool {
	m.folder == folder::SENT || m.folder == folder::DRAFTS
}

/// `statusOf`.
fn status_of(messages: &[IndexedMessage]) -> ThreadStatus {
	let in_folder = |f: &str| messages.iter().any(|m| m.folder == f);
	if in_folder(folder::INBOX) {
		return ThreadStatus::Active;
	}
	if in_folder(folder::ARCHIVE) {
		return if messages.iter().any(|m| has(m, keyword::CLOSED)) {
			ThreadStatus::Closed
		} else {
			ThreadStatus::Archived
		};
	}
	if in_folder(folder::TRASH) {
		return ThreadStatus::Trash;
	}
	if in_folder(folder::SPAM) {
		return ThreadStatus::Spam;
	}
	// Custom folders count as active; a conversation only in Sent too.
	ThreadStatus::Active
}

/// `summarize`. `messages` is never empty.
pub(crate) fn summarize(
	mailbox_id: &str,
	mailbox_email: &str,
	root: &str,
	messages: Vec<IndexedMessage>,
) -> ThreadSummary {
	let mut sorted = messages;
	// Array#sort is stable.
	sorted.sort_by_key(|m| m.received_at);
	let first = &sorted[0];
	let last = &sorted[sorted.len() - 1];
	let mut participants: Vec<String> = Vec::new();
	for m in &sorted {
		for a in m
			.headers
			.from
			.iter()
			.chain(&m.headers.to)
			.chain(&m.headers.cc)
		{
			if a.address != mailbox_email && !participants.contains(&a.address) {
				participants.push(a.address.clone());
			}
		}
	}
	let mut label_ids: Vec<String> = Vec::new();
	for m in &sorted {
		for flag in &m.flags {
			if let Some(id) = flag.strip_prefix(keyword::LABEL_PREFIX) {
				let id = format!("lbl_{id}");
				if !label_ids.contains(&id) {
					label_ids.push(id);
				}
			}
		}
	}
	ThreadSummary {
		id: to_thread_id(mailbox_id, root),
		root: root.to_string(),
		mailbox_id: mailbox_id.to_string(),
		subject: first.headers.subject.clone(),
		last_message_preview: Some(last.headers.snippet.clone()).filter(|s| !s.is_empty()),
		last_message_at: last.received_at,
		created_at: first.received_at,
		status: status_of(&sorted),
		message_count: sorted.len(),
		participants,
		is_read: sorted
			.iter()
			.filter(|m| !is_outgoing(m))
			.all(|m| has(m, "\\Seen")),
		is_starred: sorted.iter().any(|m| has(m, "\\Flagged")),
		is_important: sorted.iter().any(|m| has(m, keyword::IMPORTANT)),
		is_pinned: sorted.iter().any(|m| has(m, keyword::PINNED)),
		label_ids,
		messages: sorted,
	}
}

/// `loadThreads`: every conversation in the mailbox (drafts excluded).
pub async fn load_threads(
	store: &Mailstore,
	mailbox_id: &str,
	email: &str,
) -> ApiResult<Vec<ThreadSummary>> {
	let index = load_index(store, email).await?;
	let mut groups: Vec<(String, Vec<IndexedMessage>)> = Vec::new();
	let mut positions: HashMap<&str, usize> = HashMap::new();
	for m in index.iter() {
		if m.folder == folder::DRAFTS {
			continue;
		}
		match positions.get(m.root.as_str()) {
			Some(&at) => groups[at].1.push(m.clone()),
			None => {
				positions.insert(&m.root, groups.len());
				groups.push((m.root.clone(), vec![m.clone()]));
			}
		}
	}
	Ok(groups
		.into_iter()
		.map(|(root, messages)| summarize(mailbox_id, email, &root, messages))
		.collect())
}

/// `inFolder`.
fn in_folder(thread: &ThreadSummary, folder: Option<&str>) -> bool {
	let has_folder = |f: &str| thread.messages.iter().any(|m| m.folder == f);
	match folder {
		// As before Dovecot: every active conversation, including ones that
		// so far only have sent messages.
		Some("inbox") => thread.status == ThreadStatus::Active,
		Some("archive" | "archived") => {
			matches!(thread.status, ThreadStatus::Archived | ThreadStatus::Closed)
		}
		Some("trash") => has_folder(folder::TRASH),
		Some("spam") => has_folder(folder::SPAM),
		Some("sent") => has_folder(folder::SENT),
		Some("starred") => {
			thread.is_starred
				&& thread.status != ThreadStatus::Trash
				&& thread.status != ThreadStatus::Spam
		}
		_ => thread.status != ThreadStatus::Spam,
	}
}

/// `matches`: subject, snippet, sender address or name contains the term.
fn matches_query(thread: &ThreadSummary, q: &str) -> bool {
	let term = q.to_lowercase();
	thread.messages.iter().any(|m| {
		m.headers
			.subject
			.as_ref()
			.is_some_and(|s| s.to_lowercase().contains(&term))
			|| m.headers.snippet.to_lowercase().contains(&term)
			|| m.headers.from.as_ref().is_some_and(|f| {
				f.address.contains(&term)
					|| f.name
						.as_ref()
						.is_some_and(|n| n.to_lowercase().contains(&term))
			})
	})
}

/// JS `a < b` on strings (UTF-16 code units).
pub(crate) fn js_less(a: &str, b: &str) -> bool {
	a.encode_utf16().lt(b.encode_utf16())
}

/// The thread order: pinned first, newest first, then by id (`a.id < b.id ?
/// -1 : 1`).
pub(crate) fn thread_order(a: &ThreadSummary, b: &ThreadSummary) -> Ordering {
	(b.is_pinned as i8 - a.is_pinned as i8)
		.cmp(&0)
		.then_with(|| {
			b.last_message_at
				.timestamp_millis()
				.cmp(&a.last_message_at.timestamp_millis())
		})
		.then_with(|| {
			if js_less(&a.id, &b.id) {
				Ordering::Less
			} else if a.id == b.id {
				Ordering::Equal
			} else {
				Ordering::Greater
			}
		})
}

/// `filterThreads`: folder, pinned, filter and search, sorted pinned first,
/// newest first, then by id.
pub fn filter_threads(
	threads: Vec<ThreadSummary>,
	options: &ThreadListOptions,
) -> Vec<ThreadSummary> {
	let q = options
		.q
		.as_deref()
		.map(|q| q.trim_matches(is_ws).to_string());
	let mut out: Vec<ThreadSummary> = threads
		.into_iter()
		.filter(|t| in_folder(t, options.folder.as_deref()))
		.filter(|t| options.is_pinned.is_none_or(|pinned| t.is_pinned == pinned))
		.filter(|t| options.filter != Some(ThreadFilter::Alerts) || t.is_important)
		.filter(|t| options.filter != Some(ThreadFilter::Tag) || !t.label_ids.is_empty())
		.filter(|t| match q.as_deref() {
			Some(q) if !q.is_empty() => matches_query(t, q),
			_ => true,
		})
		.collect();
	out.sort_by(thread_order);
	out
}

/// `findThread`.
pub async fn find_thread(
	store: &Mailstore,
	mailbox_id: &str,
	email: &str,
	root: &str,
) -> ApiResult<Option<ThreadSummary>> {
	let index = load_index(store, email).await?;
	let messages: Vec<IndexedMessage> = index
		.iter()
		.filter(|m| m.root == root && m.folder != folder::DRAFTS)
		.cloned()
		.collect();
	Ok((!messages.is_empty()).then(|| summarize(mailbox_id, email, root, messages)))
}

// ─── Changes ─────────────────────────────────────────────────────────

/// `byFolder`: groups messages by folder so each doveadm call names its
/// mailbox (folders in first-seen order).
fn by_folder(messages: &[IndexedMessage]) -> Vec<(&str, Vec<&IndexedMessage>)> {
	let mut out: Vec<(&str, Vec<&IndexedMessage>)> = Vec::new();
	for m in messages {
		match out.iter_mut().find(|(f, _)| *f == m.folder) {
			Some((_, list)) => list.push(m),
			None => out.push((&m.folder, vec![m])),
		}
	}
	out
}

/// `uidQuery`.
fn uid_query(folder: &str, messages: &[&IndexedMessage]) -> Value {
	let uids: Vec<String> = messages.iter().map(|m| m.uid.to_string()).collect();
	json!(["mailbox", folder, "uid", uids.join(",")])
}

/// `addFlags`.
pub async fn add_flags(
	store: &Mailstore,
	email: &str,
	messages: &[IndexedMessage],
	flags: &[&str],
) -> ApiResult<()> {
	for (folder, list) in by_folder(messages) {
		store
			.doveadm(
				"flagsAdd",
				json!({ "user": email, "flag": flags, "query": uid_query(folder, &list) }),
			)
			.await?;
	}
	invalidate_index(store, email);
	Ok(())
}

/// `removeFlags`.
pub async fn remove_flags(
	store: &Mailstore,
	email: &str,
	messages: &[IndexedMessage],
	flags: &[&str],
) -> ApiResult<()> {
	for (folder, list) in by_folder(messages) {
		store
			.doveadm(
				"flagsRemove",
				json!({ "user": email, "flag": flags, "query": uid_query(folder, &list) }),
			)
			.await?;
	}
	invalidate_index(store, email);
	Ok(())
}

/// `moveMessages`.
pub async fn move_messages(
	store: &Mailstore,
	email: &str,
	messages: &[IndexedMessage],
	destination: &str,
) -> ApiResult<()> {
	for (folder, list) in by_folder(messages) {
		if folder == destination {
			continue;
		}
		store
			.doveadm(
				"move",
				json!({
					"user": email,
					"destinationMailbox": destination,
					"query": uid_query(folder, &list),
				}),
			)
			.await?;
	}
	invalidate_index(store, email);
	Ok(())
}

/// `expungeMessages`.
pub async fn expunge_messages(
	store: &Mailstore,
	email: &str,
	messages: &[IndexedMessage],
) -> ApiResult<()> {
	for (folder, list) in by_folder(messages) {
		store
			.doveadm(
				"expunge",
				json!({ "user": email, "query": uid_query(folder, &list) }),
			)
			.await?;
	}
	invalidate_index(store, email);
	Ok(())
}

/// `applyThreadAction`: a dashboard/API thread action on the conversation's
/// messages.
pub async fn apply_thread_action(
	store: &Mailstore,
	email: &str,
	thread: &ThreadSummary,
	action: ThreadAction,
) -> ApiResult<()> {
	let all = &thread.messages;
	let incoming: Vec<IndexedMessage> = all.iter().filter(|m| !is_outgoing(m)).cloned().collect();
	let r#where = |folders: &[&str]| -> Vec<IndexedMessage> {
		incoming
			.iter()
			.filter(|m| folders.contains(&m.folder.as_str()))
			.cloned()
			.collect()
	};
	match action {
		ThreadAction::Archive => {
			move_messages(
				store,
				email,
				&r#where(&[folder::INBOX, folder::SPAM]),
				folder::ARCHIVE,
			)
			.await
		}
		ThreadAction::Close => {
			add_flags(store, email, all, &[keyword::CLOSED]).await?;
			move_messages(
				store,
				email,
				&r#where(&[folder::INBOX, folder::SPAM]),
				folder::ARCHIVE,
			)
			.await
		}
		ThreadAction::Reopen => {
			remove_flags(store, email, all, &[keyword::CLOSED]).await?;
			move_messages(
				store,
				email,
				&r#where(&[folder::ARCHIVE, folder::TRASH, folder::SPAM]),
				folder::INBOX,
			)
			.await
		}
		ThreadAction::Unarchive | ThreadAction::Restore => {
			move_messages(
				store,
				email,
				&r#where(&[folder::ARCHIVE, folder::TRASH, folder::SPAM]),
				folder::INBOX,
			)
			.await
		}
		ThreadAction::Trash => move_messages(store, email, &incoming, folder::TRASH).await,
		ThreadAction::Spam => move_messages(store, email, &incoming, folder::SPAM).await,
		ThreadAction::Unspam => {
			move_messages(store, email, &r#where(&[folder::SPAM]), folder::INBOX).await
		}
		ThreadAction::Read => add_flags(store, email, all, &["\\Seen"]).await,
		ThreadAction::Unread => remove_flags(store, email, all, &["\\Seen"]).await,
		ThreadAction::Star => match incoming.last().or(all.last()) {
			Some(latest) => {
				add_flags(store, email, std::slice::from_ref(latest), &["\\Flagged"]).await
			}
			None => Ok(()),
		},
		ThreadAction::Unstar => remove_flags(store, email, all, &["\\Flagged"]).await,
		ThreadAction::Important => add_flags(store, email, all, &[keyword::IMPORTANT]).await,
		ThreadAction::Unimportant => remove_flags(store, email, all, &[keyword::IMPORTANT]).await,
		ThreadAction::Pin => add_flags(store, email, all, &[keyword::PINNED]).await,
		ThreadAction::Unpin => remove_flags(store, email, all, &[keyword::PINNED]).await,
	}
}

/// `deleteThread`.
pub async fn delete_thread(
	store: &Mailstore,
	email: &str,
	thread: &ThreadSummary,
) -> ApiResult<()> {
	expunge_messages(store, email, &thread.messages).await
}

#[cfg(test)]
mod tests {
	use super::*;

	use chrono::TimeZone;

	use crate::mailstore::message_index::{Address, MessageHeaders};

	fn msg(guid: &str, folder: &str, at: i64, from: &str, flags: &[&str]) -> IndexedMessage {
		IndexedMessage {
			headers: MessageHeaders {
				message_id: None,
				in_reply_to: None,
				references: vec![],
				subject: Some(format!("S {guid}")),
				from: Some(Address {
					address: from.into(),
					name: Some("Ann".into()),
				}),
				to: vec![Address {
					address: "me@x.com".into(),
					name: None,
				}],
				cc: vec![],
				date: None,
				snippet: format!("snip {guid}"),
			},
			guid: guid.into(),
			folder: folder.into(),
			uid: 1,
			flags: flags.iter().map(|f| f.to_string()).collect(),
			received_at: Utc.timestamp_opt(at, 0).unwrap(),
			size: 1,
			root: "<r@x>".into(),
		}
	}

	#[test]
	fn summaries_follow_summarize() {
		let t = summarize(
			"mbx_1",
			"me@x.com",
			"<r@x>",
			vec![
				msg("b", "Sent", 20, "me@x.com", &[]),
				msg(
					"a",
					"INBOX",
					10,
					"a@x.com",
					&["\\Seen", "$Label_x", "$Important"],
				),
			],
		);
		assert_eq!(t.subject.as_deref(), Some("S a"));
		assert_eq!(t.last_message_preview.as_deref(), Some("snip b"));
		assert_eq!(t.status, ThreadStatus::Active);
		assert_eq!(t.participants, vec!["a@x.com"]);
		// Only incoming messages count for read state.
		assert!(t.is_read);
		assert!(t.is_important);
		assert_eq!(t.label_ids, vec!["lbl_x"]);
		assert_eq!(t.messages[0].guid, "a");

		let closed = summarize(
			"mbx_1",
			"me@x.com",
			"<r@x>",
			vec![msg("a", "Archive", 1, "a@x.com", &["$Closed"])],
		);
		assert_eq!(closed.status, ThreadStatus::Closed);
		let spam = summarize(
			"mbx_1",
			"me@x.com",
			"<r@x>",
			vec![msg("a", "Junk", 1, "a@x.com", &[])],
		);
		assert_eq!(spam.status, ThreadStatus::Spam);
	}

	#[test]
	fn filtering_and_order_follow_filter_threads() {
		let make = |root: &str, folder: &str, at: i64, flags: &[&str]| {
			summarize(
				"mbx_1",
				"me@x.com",
				root,
				vec![msg(root, folder, at, "a@x.com", flags)],
			)
		};
		let threads = vec![
			make("old", "INBOX", 10, &[]),
			make("new", "INBOX", 20, &[]),
			make("pinned", "INBOX", 5, &["$Pinned"]),
			make("junk", "Junk", 30, &[]),
			make("star", "Trash", 40, &["\\Flagged"]),
		];
		let ids = |list: Vec<ThreadSummary>| list.into_iter().map(|t| t.root).collect::<Vec<_>>();
		assert_eq!(
			ids(filter_threads(
				threads.clone(),
				&ThreadListOptions::default()
			)),
			vec!["pinned", "star", "new", "old"]
		);
		assert_eq!(
			ids(filter_threads(
				threads.clone(),
				&ThreadListOptions {
					folder: Some("inbox".into()),
					is_pinned: Some(false),
					..ThreadListOptions::default()
				}
			)),
			vec!["new", "old"]
		);
		assert_eq!(
			ids(filter_threads(
				threads.clone(),
				&ThreadListOptions {
					folder: Some("starred".into()),
					..ThreadListOptions::default()
				}
			)),
			Vec::<String>::new()
		);
		assert_eq!(
			ids(filter_threads(
				threads,
				&ThreadListOptions {
					q: Some("  SNIP JUNK ".into()),
					folder: Some("spam".into()),
					..ThreadListOptions::default()
				}
			)),
			vec!["junk"]
		);
	}

	#[test]
	fn by_folder_keeps_first_seen_order() {
		let list = vec![
			msg("a", "INBOX", 1, "a@x.com", &[]),
			msg("b", "Sent", 1, "a@x.com", &[]),
			msg("c", "INBOX", 1, "a@x.com", &[]),
		];
		let groups = by_folder(&list);
		assert_eq!(groups[0].0, "INBOX");
		assert_eq!(groups[0].1.len(), 2);
		assert_eq!(
			uid_query("INBOX", &groups[0].1),
			json!(["mailbox", "INBOX", "uid", "1,1"])
		);
	}

	#[test]
	fn label_keywords() {
		assert_eq!(label_keyword("lbl_abc123"), "$Label_abc123");
		assert_eq!(label_keyword("abc"), "$Label_abc");
	}

	#[test]
	fn actions_use_the_typescript_names() {
		let action: ThreadAction = serde_json::from_str("\"unimportant\"").unwrap();
		assert_eq!(action, ThreadAction::Unimportant);
		assert_eq!(action.as_str(), "unimportant");
		assert!(serde_json::from_str::<ThreadAction>("\"Archive\"").is_err());
	}
}
