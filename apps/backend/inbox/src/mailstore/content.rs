//! `content.ts`: full message content (bodies, attachments, headers), parsed
//! from the source Dovecot stores. Parsed messages are cached by GUID without
//! attachment bytes; attachment downloads re-read the source.
//!
//! Parsing is [`super::mime::simple_parser`], the mailparser port.

use std::{
	collections::{HashMap, HashSet},
	sync::Mutex,
};

use reloop_service::{ApiError, ApiResult};
use serde_json::{Map, Value, json};

use super::{
	Mailstore,
	message_index::InsertionOrdered,
	mime::{ParseOptions, ParsedMail, simple_parser},
};
use crate::js::parse_float;

/// `MAX_CACHED`: parsed messages kept.
pub const MAX_CACHED: usize = 500;

/// `AttachmentMeta`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentMeta {
	pub index: usize,
	/// `a.filename ?? attachment-<index + 1>`.
	pub filename: String,
	/// `a.contentType || application/octet-stream`.
	pub content_type: String,
	pub size: i64,
	pub content_disposition: Option<String>,
	/// mailparser's `cid` (without angle brackets).
	pub content_id: Option<String>,
}

/// `MessageContent`.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageContent {
	pub text: Option<String>,
	pub html: Option<String>,
	pub reply_to: Option<String>,
	/// Lowercased addresses.
	pub bcc: Vec<String>,
	/// mailparser's `headers` map (lowercase names, header order) with each
	/// value flattened by `headerValue`. Values are JSON strings.
	pub headers: Map<String, Value>,
	pub spam_score: Option<f64>,
	pub attachments: Vec<AttachmentMeta>,
}

/// One attachment's bytes (`getAttachment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentContent {
	pub filename: String,
	pub content_type: String,
	pub content: Vec<u8>,
}

/// The parsed-content cache (`cache`: 500 messages by GUID, oldest evicted
/// first).
#[derive(Debug, Default)]
pub struct ContentCache {
	cache: Mutex<InsertionOrdered<MessageContent>>,
}

/// `fetchSource`: the raw RFC 5322 source, or `None` when the message does
/// not exist (or `guid` is not 32 lowercase hex digits).
pub async fn fetch_source(store: &Mailstore, email: &str, guid: &str) -> ApiResult<Option<String>> {
	if !is_guid(guid) {
		return Ok(None);
	}
	let rows = store
		.doveadm(
			"fetch",
			json!({ "user": email, "field": ["text"], "query": ["guid", guid] }),
		)
		.await?;
	Ok(rows
		.first()
		.and_then(|row| row.get("text"))
		.and_then(|text| match text {
			Value::Null => None,
			Value::String(s) => Some(s.clone()),
			other => Some(other.to_string()),
		}))
}

/// `GUID_RE`: `^[0-9a-f]{32}$`.
fn is_guid(guid: &str) -> bool {
	guid.len() == 32 && guid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `parseSource`: `simpleParser(source, { skipImageLinks, skipTextLinks })`.
pub fn parse_source(source: &str) -> ParsedMail {
	simple_parser(
		source.as_bytes(),
		&ParseOptions {
			skip_image_links: true,
			skip_text_links: true,
			..ParseOptions::default()
		},
	)
}

/// `attachmentsOf`.
fn attachments_of(parsed: &ParsedMail) -> Vec<AttachmentMeta> {
	parsed
		.attachments
		.iter()
		.enumerate()
		.map(|(index, a)| AttachmentMeta {
			index,
			filename: a
				.filename
				.clone()
				.unwrap_or_else(|| format!("attachment-{}", index + 1)),
			content_type: if a.content_type.is_empty() {
				"application/octet-stream".into()
			} else {
				a.content_type.clone()
			},
			size: a.size as i64,
			content_disposition: a.content_disposition.clone(),
			content_id: a.cid.clone(),
		})
		.collect()
}

/// The content of a parsed source (the body of `getContent`).
pub fn content_of(parsed: &ParsedMail) -> MessageContent {
	let headers = parsed.headers.clone();
	let score = headers
		.get("x-spam-score")
		.and_then(Value::as_str)
		.map_or(f64::NAN, parse_float);
	let bcc = parsed
		.bcc
		.iter()
		.map(|a| a.address.to_lowercase())
		.filter(|a| !a.is_empty())
		.collect();
	MessageContent {
		text: parsed.text.clone(),
		html: parsed.html.clone(),
		reply_to: parsed
			.reply_to
			.first()
			.filter(|a| !a.is_group)
			.map(|a| a.address.clone()),
		bcc,
		headers,
		spam_score: score.is_finite().then_some(score),
		attachments: attachments_of(parsed),
	}
}

/// `getContent`.
pub async fn get_content(
	store: &Mailstore,
	email: &str,
	guid: &str,
) -> ApiResult<Option<MessageContent>> {
	if let Some(hit) = store.content.cache.lock().unwrap().get(guid) {
		return Ok(Some(hit.clone()));
	}

	let Some(source) = fetch_source(store, email, guid).await? else {
		return Ok(None);
	};
	let content = content_of(&parse_source(&source));
	let mut cache = store.content.cache.lock().unwrap();
	cache.set(guid.to_string(), content.clone());
	cache.evict_oldest_over(MAX_CACHED);
	Ok(Some(content))
}

/// `getContents`: content of many messages, at most 8 doveadm reads at a
/// time. Unknown GUIDs are left out.
pub async fn get_contents(
	store: &Mailstore,
	email: &str,
	guids: &[String],
) -> ApiResult<HashMap<String, MessageContent>> {
	let mut seen = HashSet::new();
	let queue: Vec<&String> = guids.iter().filter(|g| seen.insert(g.as_str())).collect();
	let queue = Mutex::new(queue.into_iter());
	let out = Mutex::new(HashMap::new());
	// `for (guid = queue.shift(); guid; ...)`: an empty GUID ends a worker.
	let worker = || async {
		loop {
			let next = queue.lock().unwrap().next();
			let Some(guid) = next.filter(|g| !g.is_empty()) else {
				return Ok::<(), ApiError>(());
			};
			if let Some(content) = get_content(store, email, guid).await? {
				out.lock().unwrap().insert(guid.clone(), content);
			}
		}
	};
	let workers = seen.len().min(8);
	futures_util::future::try_join_all((0..workers).map(|_| worker())).await?;
	Ok(out.into_inner().unwrap())
}

/// `getAttachment`: attachment `index` of the message, re-read from source.
pub async fn get_attachment(
	store: &Mailstore,
	email: &str,
	guid: &str,
	index: usize,
) -> ApiResult<Option<AttachmentContent>> {
	let Some(source) = fetch_source(store, email, guid).await? else {
		return Ok(None);
	};
	let parsed = parse_source(&source);
	let Some(attachment) = parsed.attachments.into_iter().nth(index) else {
		return Ok(None);
	};
	Ok(Some(AttachmentContent {
		filename: attachment
			.filename
			.unwrap_or_else(|| format!("attachment-{}", index + 1)),
		content_type: if attachment.content_type.is_empty() {
			"application/octet-stream".into()
		} else {
			attachment.content_type
		},
		content: attachment.content,
	}))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn content_maps_parsed_mail_like_get_content() {
		let raw = concat!(
			"From: a@x.com\r\nBcc: B@X.com, Grp: ;\r\nReply-To: R@x.com\r\n",
			"X-Spam-Score: 4.2 (spam)\r\nDelivered-To: d@x.com\r\n",
			"Content-Type: multipart/mixed; boundary=b\r\n\r\n",
			"--b\r\nContent-Type: text/plain\r\n\r\nHello\r\n",
			"--b\r\nContent-Type: application/octet-stream\r\n\r\nxyz\r\n",
			"--b--\r\n"
		);
		let content = content_of(&parse_source(raw));
		assert_eq!(content.text.as_deref(), Some("Hello"));
		assert_eq!(content.html, None);
		assert_eq!(content.reply_to.as_deref(), Some("R@x.com"));
		assert_eq!(content.bcc, vec!["b@x.com"]);
		assert_eq!(content.spam_score, Some(4.2));
		assert_eq!(content.headers["delivered-to"], "d@x.com");
		assert_eq!(content.attachments.len(), 1);
		let a = &content.attachments[0];
		assert_eq!(a.filename, "attachment-1");
		assert_eq!(a.content_type, "application/octet-stream");
		assert_eq!(a.size, 3);
		assert_eq!(a.content_disposition, None);
		assert_eq!(a.content_id, None);
	}

	#[test]
	fn a_group_reply_to_is_null() {
		let content = content_of(&parse_source("Reply-To: Team: a@x.com;\r\n\r\nx"));
		assert_eq!(content.reply_to, None);
	}

	#[test]
	fn guids_are_32_lowercase_hex_digits() {
		assert!(is_guid("0123456789abcdef0123456789abcdef"));
		assert!(!is_guid("0123456789ABCDEF0123456789abcdef"));
		assert!(!is_guid("abc"));
	}
}
