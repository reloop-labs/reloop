//! `lib/inbound-attachment-content.ts` (all but `attachmentResponse`, which
//! is `attachment_response.rs`): `matchInboundAttachment`,
//! `extractInboundAttachmentContent` and `forwardableInboundAttachments`
//! (attachments of a legacy received message, base64 for the send API;
//! parts the HTML embeds via `cid:` always go along). Parsing goes through
//! `mailstore::mime::simple_parser`.

use base64::{Engine, engine::general_purpose::STANDARD};
use reloop_service::scope::js_trim;

#[cfg(test)]
use crate::mailstore::content::AttachmentContent;
use crate::mailstore::{
	mime::{ParseOptions, ParsedAttachment, simple_parser},
	service::ForwardAttachment,
};

/// `StoredInboundAttachment`: an `inbound_attachment` row's metadata.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct StoredInboundAttachment {
	pub filename: String,
	pub content_type: String,
	pub size: i32,
	pub content_id: Option<String>,
	pub checksum: Option<String>,
}

/// `normalizeCid`: trimmed, one leading `<` and one trailing `>` dropped,
/// lowercased.
fn normalize_cid(cid: Option<&str>) -> String {
	let trimmed = js_trim(cid.unwrap_or_default());
	let trimmed = trimmed.strip_prefix('<').unwrap_or(trimmed);
	let trimmed = trimmed.strip_suffix('>').unwrap_or(trimmed);
	trimmed.to_lowercase()
}

/// `p.filename || "unnamed"`.
fn filename_or_unnamed(part: &ParsedAttachment) -> &str {
	part.filename
		.as_deref()
		.filter(|f| !f.is_empty())
		.unwrap_or("unnamed")
}

/// `matchInboundAttachment`: the MIME part a stored `inbound_attachment`
/// row was created from (by checksum, then content id, then filename and
/// size, then filename). Rows only hold metadata; the bytes live in
/// `inbound_email.raw_message`.
// Exported by the TS module, but only its tests call it (no route does).
#[cfg(test)]
pub fn match_inbound_attachment<'a>(
	parts: &'a [ParsedAttachment],
	stored: &StoredInboundAttachment,
) -> Option<&'a ParsedAttachment> {
	match_index(parts, stored).map(|i| &parts[i])
}

fn match_index(parts: &[ParsedAttachment], stored: &StoredInboundAttachment) -> Option<usize> {
	if let Some(checksum) = stored.checksum.as_deref().filter(|c| !c.is_empty())
		&& let Some(i) = parts.iter().position(|p| p.checksum == checksum)
	{
		return Some(i);
	}
	let cid = normalize_cid(stored.content_id.as_deref());
	if !cid.is_empty()
		&& let Some(i) = parts
			.iter()
			.position(|p| normalize_cid(p.content_id.as_deref()) == cid)
	{
		return Some(i);
	}
	parts
		.iter()
		.position(|p| {
			filename_or_unnamed(p) == stored.filename
				&& i64::try_from(p.size).ok() == Some(i64::from(stored.size))
		})
		.or_else(|| {
			parts
				.iter()
				.position(|p| filename_or_unnamed(p) == stored.filename)
		})
}

/// `extractInboundAttachmentContent`: an inbound attachment's bytes from the
/// stored raw RFC 822 message.
// Exported by the TS module, but only its tests call it (no route does).
#[cfg(test)]
pub fn extract_inbound_attachment_content(
	raw_message: &str,
	stored: &StoredInboundAttachment,
) -> Option<AttachmentContent> {
	let parsed = simple_parser(raw_message.as_bytes(), &ParseOptions::default());
	let part = match_inbound_attachment(&parsed.attachments, stored)?;
	let filename = [Some(stored.filename.as_str()), part.filename.as_deref()]
		.into_iter()
		.flatten()
		.find(|f| !f.is_empty())
		.unwrap_or("attachment")
		.to_string();
	let content_type = [stored.content_type.as_str(), part.content_type.as_str()]
		.into_iter()
		.find(|t| !t.is_empty())
		.unwrap_or("application/octet-stream")
		.to_string();
	Some(AttachmentContent {
		filename,
		content_type,
		content: part.content.clone(),
	})
}

/// `forwardableInboundAttachments`: attachments of a received message,
/// base64-encoded for the send API. `selected` = stored rows the user kept
/// (`None` = all). Parts the HTML embeds via `cid:` always go along, or the
/// forwarded body breaks.
pub fn forwardable_inbound_attachments(
	raw_message: &str,
	selected: Option<&[StoredInboundAttachment]>,
) -> Vec<ForwardAttachment> {
	// keepCidLinks: by default mailparser inlines cid: images as data: URIs.
	let parsed = simple_parser(
		raw_message.as_bytes(),
		&ParseOptions {
			keep_cid_links: true,
			..ParseOptions::default()
		},
	);
	let parts = &parsed.attachments;
	let html = parsed.html.as_deref().unwrap_or_default().to_lowercase();
	let mut keep = vec![false; parts.len()];
	for (i, part) in parts.iter().enumerate() {
		let cid = normalize_cid(part.content_id.as_deref());
		if (!cid.is_empty() && html.contains(&format!("cid:{cid}"))) || selected.is_none() {
			keep[i] = true;
		}
	}
	for row in selected.unwrap_or_default() {
		if let Some(i) = match_index(parts, row) {
			keep[i] = true;
		}
	}
	parts
		.iter()
		.zip(keep)
		.filter(|(_, keep)| *keep)
		.map(|(att, _)| ForwardAttachment {
			content: STANDARD.encode(&att.content),
			filename: att
				.filename
				.as_deref()
				.filter(|f| !f.is_empty())
				.unwrap_or("attachment")
				.to_string(),
			content_type: if att.content_type.is_empty() {
				"application/octet-stream".to_string()
			} else {
				att.content_type.clone()
			},
			content_id: att
				.content_id
				.as_deref()
				.filter(|c| !c.is_empty())
				.map(|c| normalize_cid(Some(c))),
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	/// `lib/inbound-attachment-content.test.ts`.
	const PDF: &[u8] = b"%PDF-1.4 fake pdf body";
	const PNG: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 1, 2, 3];

	fn raw() -> String {
		[
			"From: a@example.com",
			"To: b@example.com",
			"Subject: files",
			"MIME-Version: 1.0",
			"Content-Type: multipart/mixed; boundary=\"b1\"",
			"",
			"--b1",
			"Content-Type: text/html; charset=utf-8",
			"",
			"<p>hi <img src=\"cid:logo@x\"></p>",
			"--b1",
			"Content-Type: application/pdf; name=\"invoice.pdf\"",
			"Content-Disposition: attachment; filename=\"invoice.pdf\"",
			"Content-Transfer-Encoding: base64",
			"",
			&STANDARD.encode(PDF),
			"--b1",
			"Content-Type: image/png",
			"Content-Disposition: inline",
			"Content-ID: <logo@x>",
			"Content-Transfer-Encoding: base64",
			"",
			&STANDARD.encode(PNG),
			"--b1--",
			"",
		]
		.join("\r\n")
	}

	fn stored(
		filename: &str,
		content_type: &str,
		size: i32,
		content_id: Option<&str>,
		checksum: Option<&str>,
	) -> StoredInboundAttachment {
		StoredInboundAttachment {
			filename: filename.into(),
			content_type: content_type.into(),
			size,
			content_id: content_id.map(Into::into),
			checksum: checksum.map(Into::into),
		}
	}

	#[test]
	fn normalize_cid_matches_the_typescript_regex() {
		assert_eq!(normalize_cid(Some(" <Logo@X> ")), "logo@x");
		assert_eq!(normalize_cid(Some("<<a>>")), "<a>");
		assert_eq!(normalize_cid(None), "");
	}

	#[test]
	fn extract_returns_bytes_matched_by_checksum_as_stored_at_receive_time() {
		let raw = raw();
		let parsed = simple_parser(raw.as_bytes(), &ParseOptions::default());
		let pdf = parsed
			.attachments
			.iter()
			.find(|a| a.filename.as_deref() == Some("invoice.pdf"))
			.unwrap();
		let file = extract_inbound_attachment_content(
			&raw,
			&stored(
				"invoice.pdf",
				"application/pdf",
				pdf.size as i32,
				None,
				Some(&pdf.checksum),
			),
		)
		.unwrap();
		assert_eq!(file.content, PDF);
	}

	#[test]
	fn extract_matches_inline_images_by_content_id() {
		let file = extract_inbound_attachment_content(
			&raw(),
			&stored("unnamed", "image/png", 0, Some("<logo@x>"), None),
		)
		.unwrap();
		assert_eq!(file.content, PNG);
	}

	#[test]
	fn extract_returns_none_when_nothing_matches() {
		let file = extract_inbound_attachment_content(
			&raw(),
			&stored("missing.zip", "application/zip", 1, None, Some("nope")),
		);
		assert!(file.is_none());
	}

	#[test]
	fn forwardable_includes_everything_by_default() {
		let out = forwardable_inbound_attachments(&raw(), None);
		let names: Vec<&str> = out.iter().map(|a| a.filename.as_str()).collect();
		assert_eq!(names, ["invoice.pdf", "attachment"]);
		assert_eq!(out[1].content_id.as_deref(), Some("logo@x"));
	}

	#[test]
	fn forwardable_with_an_empty_selection_still_keeps_images_the_body_embeds() {
		let out = forwardable_inbound_attachments(&raw(), Some(&[]));
		let types: Vec<&str> = out.iter().map(|a| a.content_type.as_str()).collect();
		assert_eq!(types, ["image/png"]);
	}

	#[test]
	fn forwardable_keeps_selected_files() {
		let out = forwardable_inbound_attachments(
			&raw(),
			Some(&[stored(
				"invoice.pdf",
				"application/pdf",
				PDF.len() as i32,
				None,
				None,
			)]),
		);
		assert_eq!(out.len(), 2);
		assert_eq!(STANDARD.decode(&out[0].content).unwrap(), PDF);
	}
}
