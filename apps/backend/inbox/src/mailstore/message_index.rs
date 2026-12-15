//! `message-index.ts`: a light index of every message in a mailbox, built
//! from Dovecot: enough to list folders, group conversations and page through
//! them without reading message bodies. Rebuilt only when a folder changes
//! (its HIGHESTMODSEQ), and headers are parsed once per message: Dovecot
//! messages are immutable, so they are cached by GUID.
//!
//! The caches are the TS module-level `Map`s, in [`IndexCache`]: `indexes`
//! (200 mailboxes, keyed by address, valid while the state key matches),
//! `inflight` (one build per mailbox at a time) and `headerCache` (100,000
//! parsed header sets by GUID).

use std::{
	collections::{BTreeMap, HashMap},
	sync::{Arc, LazyLock, Mutex},
};

use chrono::{DateTime, Utc};
use regex::Regex;
use reloop_mailstore::Row;
use reloop_service::ApiResult;
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use super::{
	Mailstore, field,
	mime::{ParseOptions, ParsedAddress, simple_parser},
};
use crate::js::{number as js_number, number_to_string, slice16};

/// `FOLDER`: Dovecot folder names.
pub mod folder {
	pub const INBOX: &str = "INBOX";
	pub const ARCHIVE: &str = "Archive";
	pub const TRASH: &str = "Trash";
	pub const SPAM: &str = "Junk";
	pub const SENT: &str = "Sent";
	pub const DRAFTS: &str = "Drafts";
}

/// `KEYWORD`: keywords Reloop sets on messages (IMAP keywords are visible to
/// mail apps).
pub mod keyword {
	pub const IMPORTANT: &str = "$Important";
	pub const PINNED: &str = "$Pinned";
	pub const CLOSED: &str = "$Closed";
	pub const LABEL_PREFIX: &str = "$Label_";
}

/// `MAX_INDEXES`: mailboxes whose index is kept.
pub const MAX_INDEXES: usize = 200;
/// `MAX_HEADERS`: parsed header sets kept (by GUID).
pub const MAX_HEADERS: usize = 100_000;

/// `Address`: lowercased address, display name or `None` (`name || null`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
	pub address: String,
	pub name: Option<String>,
}

/// `MessageHeaders`.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageHeaders {
	pub message_id: Option<String>,
	pub in_reply_to: Option<String>,
	pub references: Vec<String>,
	pub subject: Option<String>,
	pub from: Option<Address>,
	pub to: Vec<Address>,
	pub cc: Vec<Address>,
	pub date: Option<DateTime<Utc>>,
	/// At most 300 characters (JS `slice(0, 300)`, UTF-16 units).
	pub snippet: String,
}

/// `IndexedMessage`: `MessageHeaders & { guid, folder, uid, flags, receivedAt,
/// size, root }`.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexedMessage {
	pub headers: MessageHeaders,
	pub guid: String,
	pub folder: String,
	pub uid: u32,
	/// Without `\Recent`.
	pub flags: Vec<String>,
	pub received_at: DateTime<Utc>,
	pub size: i64,
	/// Conversation key: the first Message-ID of the thread.
	pub root: String,
}

impl IndexedMessage {
	pub fn has_flag(&self, flag: &str) -> bool {
		self.flags.iter().any(|f| f == flag)
	}
}

/// A JS `Map` used as a bounded cache: keys in insertion order, the oldest
/// evicted first. Reads do not refresh a key.
#[derive(Debug)]
pub struct InsertionOrdered<V> {
	entries: HashMap<String, (u64, V)>,
	order: BTreeMap<u64, String>,
	next: u64,
}

impl<V> Default for InsertionOrdered<V> {
	fn default() -> Self {
		Self {
			entries: HashMap::new(),
			order: BTreeMap::new(),
			next: 0,
		}
	}
}

impl<V> InsertionOrdered<V> {
	pub fn get(&self, key: &str) -> Option<&V> {
		self.entries.get(key).map(|(_, v)| v)
	}

	pub fn contains_key(&self, key: &str) -> bool {
		self.entries.contains_key(key)
	}

	#[cfg(test)]
	pub fn len(&self) -> usize {
		self.entries.len()
	}

	/// `map.delete(key)`.
	pub fn delete(&mut self, key: &str) {
		if let Some((seq, _)) = self.entries.remove(key) {
			self.order.remove(&seq);
		}
	}

	/// `map.set(key, value)`: an existing key keeps its place.
	pub fn set(&mut self, key: String, value: V) {
		if let Some(slot) = self.entries.get_mut(&key) {
			slot.1 = value;
			return;
		}
		let seq = self.next;
		self.next += 1;
		self.order.insert(seq, key.clone());
		self.entries.insert(key, (seq, value));
	}

	/// Drops the oldest key while there are more than `max`.
	pub fn evict_oldest_over(&mut self, max: usize) {
		if self.entries.len() > max
			&& let Some((_, oldest)) = self.order.pop_first()
		{
			self.entries.remove(&oldest);
		}
	}

	/// `remember(map, key, value, max)`: moves the key to the newest end.
	pub fn remember(&mut self, key: String, value: V, max: usize) {
		self.delete(&key);
		self.set(key, value);
		self.evict_oldest_over(max);
	}
}

/// `CachedIndex`.
#[derive(Debug, Clone)]
struct CachedIndex {
	state_key: String,
	messages: Arc<Vec<IndexedMessage>>,
}

type Inflight = Arc<OnceCell<ApiResult<Arc<Vec<IndexedMessage>>>>>;

/// The per-process caches (`indexes`, `inflight`, `headerCache`).
#[derive(Debug, Default)]
pub struct IndexCache {
	indexes: Mutex<InsertionOrdered<CachedIndex>>,
	inflight: Mutex<HashMap<String, Inflight>>,
	headers: Mutex<InsertionOrdered<MessageHeaders>>,
}

/// `HEADER_FIELDS`.
const HEADER_FIELDS: [&str; 8] = [
	"message-id",
	"in-reply-to",
	"references",
	"subject",
	"from",
	"to",
	"cc",
	"date",
];

/// `threadRoot`.
pub fn thread_root(guid: &str, headers: &MessageHeaders) -> String {
	headers
		.references
		.first()
		.or(headers.in_reply_to.as_ref())
		.or(headers.message_id.as_ref())
		.cloned()
		.unwrap_or_else(|| format!("guid:{guid}"))
}

/// `addresses()`: entries with an address, lowercased; `name || null`.
fn addresses(list: &[ParsedAddress]) -> Vec<Address> {
	list.iter()
		.filter(|a| !a.address.is_empty())
		.map(|a| Address {
			address: a.address.to_lowercase(),
			name: Some(a.name.clone()).filter(|n| !n.is_empty()),
		})
		.collect()
}

/// `row[name]`, `undefined` when absent.
fn text<'r>(row: &'r Row, name: &str) -> Option<&'r str> {
	field(row, name)
}

/// `parseHeaders`: the few header fields doveadm returned, decoding RFC 2047
/// words.
pub fn parse_headers(row: &Row) -> MessageHeaders {
	static NEWLINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\r?\n").expect("valid regex"));
	let block: String = HEADER_FIELDS
		.iter()
		.map(|name| match text(row, &format!("hdr.{name}")) {
			Some(value) if !value.is_empty() => {
				format!("{name}: {}\r\n", NEWLINE.replace_all(value, "\r\n "))
			}
			_ => String::new(),
		})
		.collect();
	let parsed = simple_parser(
		format!("{block}\r\n").as_bytes(),
		&ParseOptions {
			skip_html_to_text: true,
			skip_text_to_html: true,
			skip_image_links: true,
			skip_text_links: true,
			keep_cid_links: false,
		},
	);
	let has_date = text(row, "hdr.date").is_some_and(|d| !d.is_empty());
	MessageHeaders {
		message_id: parsed.message_id,
		in_reply_to: parsed.in_reply_to,
		references: parsed.references,
		subject: parsed.subject,
		from: addresses(&parsed.from).into_iter().next(),
		to: addresses(&parsed.to),
		cc: addresses(&parsed.cc),
		date: if has_date { parsed.date } else { None },
		snippet: slice16(text(row, "body.snippet").unwrap_or(""), 300).to_string(),
	}
}

/// `` `${value}` `` of a row field (`"undefined"` when absent).
fn template(row: &Row, name: &str) -> String {
	match row.get(name) {
		None => "undefined".into(),
		Some(Value::String(s)) => s.clone(),
		Some(Value::Null) => "null".into(),
		Some(other) => other.to_string(),
	}
}

/// `stateKey`: every folder's uidvalidity, highestmodseq and count.
async fn state_key(store: &Mailstore, email: &str) -> ApiResult<String> {
	let rows = store
		.doveadm(
			"mailboxStatus",
			json!({
				"user": email,
				"field": ["uidvalidity", "highestmodseq", "messages"],
				"mailboxMask": ["*"],
			}),
		)
		.await?;
	let mut keys: Vec<String> = rows
		.iter()
		.map(|r| {
			format!(
				"{}:{}:{}:{}",
				template(r, "mailbox"),
				template(r, "uidvalidity"),
				template(r, "highestmodseq"),
				template(r, "messages")
			)
		})
		.collect();
	// JS sorts by UTF-16 code units.
	keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
	Ok(keys.join("|"))
}

/// `Number(s)` for a doveadm number (`0` where JS gave `NaN`).
fn number(value: Option<&str>) -> f64 {
	let n = match value {
		None => 0.0,
		Some(s) => js_number(s).unwrap_or(f64::NAN),
	};
	if n.is_nan() { 0.0 } else { n }
}

/// `new Date(`${row["date.received"]?.replace(" ", "T")}Z`)`.
fn received_date(value: Option<&str>) -> Option<DateTime<Utc>> {
	let value = value?.replacen(' ', "T", 1);
	DateTime::parse_from_rfc3339(&format!("{value}Z"))
		.ok()
		.map(|d| d.with_timezone(&Utc))
		.or_else(|| {
			chrono::NaiveDateTime::parse_from_str(&value, "%Y-%m-%dT%H:%M")
				.ok()
				.map(|d| d.and_utc())
		})
}

async fn build(store: &Mailstore, email: &str, key: String) -> ApiResult<Arc<Vec<IndexedMessage>>> {
	let rows = store
		.doveadm(
			"fetch",
			json!({
				"user": email,
				"field": ["guid", "mailbox", "uid", "flags", "date.received", "size.virtual"],
				"query": ["all"],
			}),
		)
		.await?;

	// Headers for messages seen for the first time, fetched per folder by UID.
	let mut missing: Vec<(String, Vec<String>)> = Vec::new();
	{
		let cache = store.index.headers.lock().unwrap();
		for row in &rows {
			let guid = text(row, "guid").unwrap_or("");
			if guid.is_empty() || cache.contains_key(guid) {
				continue;
			}
			let folder = text(row, "mailbox").unwrap_or("").to_string();
			let uid = number_to_string(
				js_number(text(row, "uid").unwrap_or("undefined")).unwrap_or(f64::NAN),
			);
			match missing.iter_mut().find(|(f, _)| *f == folder) {
				Some((_, uids)) => uids.push(uid),
				None => missing.push((folder, vec![uid])),
			}
		}
	}
	for (folder, uids) in &missing {
		for chunk in uids.chunks(500) {
			let mut fields = vec!["guid".to_string(), "body.snippet".to_string()];
			fields.extend(HEADER_FIELDS.iter().map(|name| format!("hdr.{name}")));
			let header_rows = store
				.doveadm(
					"fetch",
					json!({
						"user": email,
						"field": fields,
						"query": ["mailbox", folder, "uid", chunk.join(",")],
					}),
				)
				.await?;
			for row in &header_rows {
				let guid = text(row, "guid").unwrap_or("");
				if guid.is_empty() || store.index.headers.lock().unwrap().contains_key(guid) {
					continue;
				}
				let headers = parse_headers(row);
				store.index.headers.lock().unwrap().remember(
					guid.to_string(),
					headers,
					MAX_HEADERS,
				);
			}
		}
	}

	let mut messages = Vec::new();
	{
		let cache = store.index.headers.lock().unwrap();
		for row in &rows {
			let guid = text(row, "guid").unwrap_or("");
			let folder = text(row, "mailbox").unwrap_or("");
			let headers = cache.get(guid).filter(|_| !guid.is_empty());
			let Some(headers) = headers.filter(|_| !folder.is_empty()) else {
				continue;
			};
			// Dovecot's received date, or the Date header when earlier: mail
			// imported later keeps its place, and a future Date can't pin a
			// message to the top. (JS kept an Invalid Date when Dovecot sent
			// none, which later failed `toISOString`; the Date header or the
			// epoch stands in.)
			let received = received_date(text(row, "date.received"));
			let received_at = match (headers.date, received) {
				(Some(date), Some(received)) if date < received => date,
				(_, Some(received)) => received,
				(Some(date), None) => date,
				(None, None) => DateTime::<Utc>::UNIX_EPOCH,
			};
			messages.push(IndexedMessage {
				headers: headers.clone(),
				guid: guid.to_string(),
				folder: folder.to_string(),
				uid: number(text(row, "uid")) as u32,
				flags: text(row, "flags")
					.unwrap_or("")
					.split(' ')
					.filter(|f| !f.is_empty() && *f != "\\Recent")
					.map(str::to_string)
					.collect(),
				received_at,
				size: number(text(row, "size.virtual")) as i64,
				root: thread_root(guid, headers),
			});
		}
	}
	let messages = Arc::new(messages);
	store.index.indexes.lock().unwrap().remember(
		email.to_string(),
		CachedIndex {
			state_key: key,
			messages: messages.clone(),
		},
		MAX_INDEXES,
	);
	Ok(messages)
}

/// `loadIndex`: every message in the mailbox, across all folders.
pub async fn load_index(store: &Mailstore, email: &str) -> ApiResult<Arc<Vec<IndexedMessage>>> {
	let key = state_key(store, email).await?;
	if let Some(cached) = store.index.indexes.lock().unwrap().get(email)
		&& cached.state_key == key
	{
		return Ok(cached.messages.clone());
	}

	// One build per mailbox at a time; callers arriving meanwhile share it.
	let cell = store
		.index
		.inflight
		.lock()
		.unwrap()
		.entry(email.to_string())
		.or_default()
		.clone();
	let result = cell.get_or_init(|| build(store, email, key)).await.clone();
	let mut inflight = store.index.inflight.lock().unwrap();
	if inflight.get(email).is_some_and(|c| Arc::ptr_eq(c, &cell)) {
		inflight.remove(email);
	}
	result
}

/// `invalidateIndex`: drops the cached index, e.g. right after this service
/// changed the mailbox.
pub fn invalidate_index(store: &Mailstore, email: &str) {
	store.index.indexes.lock().unwrap().delete(email);
}

#[cfg(test)]
mod tests {
	use super::*;

	fn headers() -> MessageHeaders {
		MessageHeaders {
			message_id: Some("<m@x>".into()),
			in_reply_to: Some("<p@x>".into()),
			references: vec!["<r@x>".into(), "<p@x>".into()],
			subject: None,
			from: None,
			to: vec![],
			cc: vec![],
			date: None,
			snippet: String::new(),
		}
	}

	#[test]
	fn insertion_ordered_evicts_the_oldest() {
		let mut map = InsertionOrdered::default();
		map.remember("a".into(), 1, 2);
		map.remember("b".into(), 2, 2);
		// Remembering again moves `a` to the newest end.
		map.remember("a".into(), 3, 2);
		map.remember("c".into(), 4, 2);
		assert_eq!(map.get("a"), Some(&3));
		assert_eq!(map.get("b"), None);
		assert_eq!(map.len(), 2);
		// `set` keeps an existing key's place.
		map.set("a".into(), 5);
		map.set("d".into(), 6);
		map.evict_oldest_over(2);
		assert_eq!(map.get("a"), None);
		assert_eq!(map.get("c"), Some(&4));
	}

	#[test]
	fn doveadm_headers_parse_like_parse_headers() {
		let row: Row = serde_json::from_value(json!({
			"guid": "g",
			"body.snippet": "x".repeat(400),
			"hdr.message-id": "<m@x>",
			"hdr.references": "<a@x>\n <b@x>",
			"hdr.subject": "=?utf-8?B?SMOpbGxv?=",
			"hdr.from": "\"Ann B\" <ANN@X.com>",
			"hdr.to": "b@x.com, Undisclosed:;",
			"hdr.cc": "",
			"hdr.date": "Tue, 1 Oct 2024 10:00:00 +0000",
		}))
		.unwrap();
		let h = parse_headers(&row);
		assert_eq!(h.message_id.as_deref(), Some("<m@x>"));
		assert_eq!(h.references, vec!["<a@x>", "<b@x>"]);
		assert_eq!(h.subject.as_deref(), Some("Héllo"));
		assert_eq!(
			h.from,
			Some(Address {
				address: "ann@x.com".into(),
				name: Some("Ann B".into())
			})
		);
		assert_eq!(h.to.len(), 1);
		assert!(h.cc.is_empty());
		assert!(h.date.is_some());
		assert_eq!(h.snippet.len(), 300);

		let row: Row = serde_json::from_value(json!({ "guid": "g" })).unwrap();
		let h = parse_headers(&row);
		assert_eq!(
			h,
			MessageHeaders {
				message_id: None,
				in_reply_to: None,
				references: vec![],
				subject: None,
				from: None,
				to: vec![],
				cc: vec![],
				date: None,
				snippet: String::new(),
			}
		);
	}

	#[test]
	fn received_dates_parse_doveadm_output() {
		assert_eq!(
			received_date(Some("2024-10-01 08:00:00")).map(|d| d.timestamp()),
			Some(1_727_769_600)
		);
		assert_eq!(received_date(None), None);
		assert_eq!(received_date(Some("garbage")), None);
	}

	#[test]
	fn thread_root_prefers_references_then_in_reply_to_then_message_id() {
		let mut h = headers();
		assert_eq!(thread_root("g", &h), "<r@x>");
		h.references.clear();
		assert_eq!(thread_root("g", &h), "<p@x>");
		h.in_reply_to = None;
		assert_eq!(thread_root("g", &h), "<m@x>");
		h.message_id = None;
		assert_eq!(thread_root("g", &h), "guid:g");
	}
}
