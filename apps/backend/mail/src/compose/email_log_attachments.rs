//! `lib/email-log-attachments.ts` (`serializeSendAttachments`): attachment
//! metadata stored on `email_log.attachments` (`outatt_<cuid2>`). The bytes
//! live in the upload store.

use serde::Serialize;

use crate::js::js_trim;
use crate::models::AttachmentInput;

/// `EmailLogAttachment` (camelCase JSON, TS key order).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailLogAttachment {
	pub id: String,
	pub filename: String,
	pub content_type: String,
	pub size: i64,
	pub storage_path: String,
	/// `attachment` or `inline`.
	pub content_disposition: String,
	pub content_id: Option<String>,
}

/// `serializeSendAttachments`.
pub fn serialize_send_attachments(
	attachments: Option<&[AttachmentInput]>,
) -> Vec<EmailLogAttachment> {
	let Some(attachments) = attachments.filter(|a| !a.is_empty()) else {
		return Vec::new();
	};
	let mut out = Vec::new();
	for att in attachments {
		let storage_path = js_trim(att.path.as_deref().unwrap_or("")).to_string();
		let filename = match js_trim(att.filename.as_deref().unwrap_or("")) {
			"" => "attachment".to_string(),
			name => name.to_string(),
		};
		// `!att.filename`: an empty filename counts as none.
		if storage_path.is_empty() && att.filename.as_deref().unwrap_or("").is_empty() {
			continue;
		}
		let content_type = match att.content_type.as_deref().map(js_trim) {
			Some(value) if !value.is_empty() => value.to_string(),
			_ => "application/octet-stream".to_string(),
		};
		// `att.content_id ? "inline" : "attachment"`: an empty id is falsy.
		let inline = att.content_id.as_deref().is_some_and(|id| !id.is_empty());
		out.push(EmailLogAttachment {
			id: format!("outatt_{}", cuid2::create_id()),
			filename,
			content_type,
			size: 0,
			storage_path,
			content_disposition: if inline { "inline" } else { "attachment" }.into(),
			content_id: att
				.content_id
				.as_deref()
				.map(js_trim)
				.filter(|id| !id.is_empty())
				.map(str::to_string),
		});
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	/// `test/email-log-attachments.test.ts`: stores filename and object key
	/// for the sent log.
	#[test]
	fn stores_filename_and_object_key_for_the_sent_log() {
		let stored = serialize_send_attachments(Some(&[AttachmentInput {
			filename: Some("invoice.pdf".into()),
			path: Some("uploads/2026/08/abc.pdf".into()),
			content_type: Some("application/pdf".into()),
			..Default::default()
		}]));
		assert_eq!(stored.len(), 1);
		assert!(stored[0].id.starts_with("outatt_"));
		assert_eq!(stored[0].filename, "invoice.pdf");
		assert_eq!(stored[0].storage_path, "uploads/2026/08/abc.pdf");
		assert_eq!(stored[0].content_type, "application/pdf");
		assert_eq!(stored[0].content_disposition, "attachment");
	}

	/// `test/email-log-attachments.test.ts`: returns an empty list when
	/// nothing was attached.
	#[test]
	fn returns_an_empty_list_when_nothing_was_attached() {
		assert!(serialize_send_attachments(None).is_empty());
		assert!(serialize_send_attachments(Some(&[])).is_empty());
	}

	#[test]
	fn json_shape_matches_ts() {
		let mut stored = serialize_send_attachments(Some(&[AttachmentInput {
			filename: Some(" ".into()),
			content_id: Some(" logo ".into()),
			..Default::default()
		}]));
		stored[0].id = "outatt_x".into();
		assert_eq!(
			serde_json::to_string(&stored).unwrap(),
			r#"[{"id":"outatt_x","filename":"attachment","contentType":"application/octet-stream","size":0,"storagePath":"","contentDisposition":"inline","contentId":"logo"}]"#
		);
		// Neither a path nor a filename: skipped.
		assert!(serialize_send_attachments(Some(&[AttachmentInput::default()])).is_empty());
	}
}
