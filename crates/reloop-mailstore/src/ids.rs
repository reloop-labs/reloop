//! Public IDs for mail stored in Dovecot (`@reloop/mailstore/ids`). They keep
//! the prefixes the API has always used and carry the mailbox, so a request
//! can be checked against the caller's organization before Dovecot is touched.
//!
//! - Message: `inb_<mailbox>_<guid>`. The guid is Dovecot's message GUID,
//!   which survives moves between folders.
//! - Thread: `thr_<mailbox>_<root>`. The root is the conversation's first
//!   Message-ID (base64url), so the ID never changes as replies arrive.
//!
//! `<mailbox>` is the mailbox ID without its `mbx_` prefix (lowercase cuid2).

use std::sync::LazyLock;

use base64::{
	Engine,
	alphabet::URL_SAFE,
	engine::{
		DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig, general_purpose::URL_SAFE_NO_PAD,
	},
};
use regex::Regex;

const MAILBOX_PREFIX: &str = "mbx_";

static MESSAGE_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^inb_([a-z0-9]{8,40})_([0-9a-f]{32})$").unwrap());
static THREAD_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^thr_([a-z0-9]{8,40})_([A-Za-z0-9_-]{1,1400})$").unwrap());
static ATTACHMENT_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^att_([0-9a-f]{32})_(\d{1,4})$").unwrap());
/// `^<[^<>\s]{1,995}>$` with JS `\s`.
static MESSAGE_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"^<[^<>\t\n\x0B\x0C\r \x{a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}]{1,995}>$",
	)
	.unwrap()
});

/// Node's lenient `Buffer.from(s, "base64url")`: padding optional, trailing
/// bits ignored, a dangling sixth-bit character dropped.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
	&URL_SAFE,
	GeneralPurposeConfig::new()
		.with_decode_allow_trailing_bits(true)
		.with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRef {
	pub mailbox_id: String,
	pub guid: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRef {
	pub mailbox_id: String,
	pub root: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentRef {
	pub guid: String,
	pub index: usize,
}

fn mailbox_part(mailbox_id: &str) -> &str {
	mailbox_id
		.strip_prefix(MAILBOX_PREFIX)
		.unwrap_or(mailbox_id)
}

/// `toMessageId`.
pub fn to_message_id(mailbox_id: &str, guid: &str) -> String {
	format!("inb_{}_{guid}", mailbox_part(mailbox_id))
}

/// `parseMessageId`.
pub fn parse_message_id(id: &str) -> Option<MessageRef> {
	let caps = MESSAGE_RE.captures(id)?;
	Some(MessageRef {
		mailbox_id: format!("{MAILBOX_PREFIX}{}", &caps[1]),
		guid: caps[2].to_string(),
	})
}

/// `toThreadId`: the root's UTF-8 bytes, base64url without padding.
pub fn to_thread_id(mailbox_id: &str, root: &str) -> String {
	format!(
		"thr_{}_{}",
		mailbox_part(mailbox_id),
		URL_SAFE_NO_PAD.encode(root.as_bytes())
	)
}

/// `parseThreadId`. The root is decoded as Node does (`toString()` replaces
/// invalid UTF-8); empty roots and roots over 1000 UTF-16 units are rejected.
pub fn parse_thread_id(id: &str) -> Option<ThreadRef> {
	let caps = THREAD_RE.captures(id)?;
	let root = decode_base64url_lenient(&caps[2]);
	if root.is_empty() || root.encode_utf16().count() > 1000 {
		return None;
	}
	Some(ThreadRef {
		mailbox_id: format!("{MAILBOX_PREFIX}{}", &caps[1]),
		root,
	})
}

fn decode_base64url_lenient(value: &str) -> String {
	// A lone character after the last full quantum carries under a byte; Node
	// drops it.
	let usable = if value.len() % 4 == 1 {
		&value[..value.len() - 1]
	} else {
		value
	};
	let bytes = LENIENT.decode(usable).unwrap_or_default();
	String::from_utf8_lossy(&bytes).into_owned()
}

/// `toAttachmentId`: the message's GUID and the attachment's position in it.
pub fn to_attachment_id(guid: &str, index: usize) -> String {
	format!("att_{guid}_{index}")
}

/// `parseAttachmentId`.
pub fn parse_attachment_id(id: &str) -> Option<AttachmentRef> {
	let caps = ATTACHMENT_RE.captures(id)?;
	Some(AttachmentRef {
		guid: caps[1].to_string(),
		index: caps[2].parse().ok()?,
	})
}

/// `threadRootMessageId`: the root Message-ID named by a thread ID, safe to
/// put in In-Reply-To and References headers; `None` for anything else
/// (including legacy `thr_` IDs).
pub fn thread_root_message_id(thread_id: &str) -> Option<String> {
	let root = parse_thread_id(thread_id)?.root;
	MESSAGE_ID_RE.is_match(&root).then_some(root)
}

#[cfg(test)]
mod tests {
	use super::*;

	const GUID: &str = "0123456789abcdef0123456789abcdef";

	#[test]
	fn message_ids_round_trip() {
		let id = to_message_id("mbx_abc123def456", GUID);
		assert_eq!(id, format!("inb_abc123def456_{GUID}"));
		assert_eq!(
			parse_message_id(&id),
			Some(MessageRef {
				mailbox_id: "mbx_abc123def456".into(),
				guid: GUID.into()
			})
		);
		// Without the prefix the mailbox part is used as is.
		assert_eq!(to_message_id("abc123def456", GUID), id);
		assert_eq!(parse_message_id("inb_short_0123"), None);
		assert_eq!(parse_message_id(&format!("inb_ABCDEFGHI_{GUID}")), None);
		assert_eq!(parse_message_id("inb_legacycuid2id"), None);
	}

	#[test]
	fn thread_ids_round_trip() {
		let root = "<CAF=abc+1@mail.example.com>";
		let id = to_thread_id("mbx_abc123def456", root);
		assert!(id.starts_with("thr_abc123def456_"));
		assert!(!id.contains('='));
		assert_eq!(
			parse_thread_id(&id),
			Some(ThreadRef {
				mailbox_id: "mbx_abc123def456".into(),
				root: root.into()
			})
		);
		assert_eq!(thread_root_message_id(&id).as_deref(), Some(root));
		// `guid:` roots are not Message-IDs.
		let guid_root = to_thread_id("mbx_abc123def456", &format!("guid:{GUID}"));
		assert_eq!(thread_root_message_id(&guid_root), None);
		assert_eq!(thread_root_message_id("thr_legacy"), None);
		// Unicode survives.
		let unicode = to_thread_id("mbx_abc123def456", "<ü@例.jp>");
		assert_eq!(parse_thread_id(&unicode).unwrap().root, "<ü@例.jp>");
	}

	#[test]
	fn thread_ids_decode_like_node() {
		// Node: Buffer.from("YWJj", "base64url") = "abc"; "YWJjZ" drops the "Z".
		assert_eq!(
			parse_thread_id("thr_abc123def456_YWJjZ").unwrap().root,
			"abc"
		);
		assert_eq!(parse_thread_id("thr_abc123def456_YQ").unwrap().root, "a");
		// One character decodes to nothing: rejected as empty.
		assert_eq!(parse_thread_id("thr_abc123def456_Y"), None);
		// Too long once decoded.
		let long = to_thread_id("mbx_abc123def456", &"a".repeat(1001));
		assert_eq!(parse_thread_id(&long), None);
	}

	#[test]
	fn message_id_header_check_uses_js_whitespace() {
		let id = to_thread_id("mbx_abc123def456", "<a\u{a0}b@x>");
		assert_eq!(thread_root_message_id(&id), None);
		let id = to_thread_id("mbx_abc123def456", "<a@b><c@d>");
		assert_eq!(thread_root_message_id(&id), None);
	}

	#[test]
	fn attachment_ids() {
		assert_eq!(to_attachment_id(GUID, 3), format!("att_{GUID}_3"));
		assert_eq!(
			parse_attachment_id(&format!("att_{GUID}_12")),
			Some(AttachmentRef {
				guid: GUID.into(),
				index: 12
			})
		);
		assert_eq!(parse_attachment_id(&format!("att_{GUID}_12345")), None);
		assert_eq!(parse_attachment_id("att_x_1"), None);
	}
}
