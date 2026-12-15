//! Request and response types of the emails routes
//! (`AdminModel.emailItem`, `emailEvent`, `emailDetail`, `emailsResponse`).

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

use crate::{
	mime_attachments::{ParsedAttachment, StoredAttachmentMeta, match_attachment},
	models::{EmailAttachment, ts, ts_opt},
};

/// Query of `GET /v1/emails`.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ListEmailsQuery {
	/// 1 to 200, default 50.
	pub limit: Option<i64>,
	/// 0 to 10,000, default 0.
	pub offset: Option<i64>,
	/// Matches sender, subject or recipients (case-insensitive).
	pub q: Option<String>,
	/// An `email_status`; any other value matches nothing.
	pub status: Option<String>,
	pub organization_id: Option<String>,
	pub user_id: Option<String>,
}

/// The validated filters of the list (and its count).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EmailListFilter {
	pub organization_id: Option<String>,
	pub user_id: Option<String>,
	pub status: Option<String>,
	/// `%q%`, escaped for `ILIKE .. ESCAPE '\'`.
	pub pattern: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailItem {
	pub id: String,
	pub organization_id: String,
	pub from_email: String,
	#[schema(value_type = Object)]
	pub to_emails: Value,
	pub subject: String,
	pub status: String,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	#[serde(serialize_with = "ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub sent_at: Option<NaiveDateTime>,
	pub attachments: Vec<EmailAttachment>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct EmailsResponse {
	pub items: Vec<EmailItem>,
	pub total: i64,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct EmailEventRow {
	pub id: String,
	#[serde(rename = "type")]
	#[sqlx(rename = "type")]
	pub kind: String,
	#[schema(value_type = Option<Object>)]
	pub metadata: Option<Value>,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailDetail {
	pub id: String,
	pub message_id: String,
	pub organization_id: String,
	pub organization_name: Option<String>,
	pub domain_id: String,
	pub domain_name: Option<String>,
	pub user_id: Option<String>,
	pub apikey_id: Option<String>,
	pub from_email: String,
	pub from_name: Option<String>,
	#[schema(value_type = Object)]
	pub to_emails: Value,
	#[schema(value_type = Option<Object>)]
	pub cc_emails: Option<Value>,
	#[schema(value_type = Option<Object>)]
	pub bcc_emails: Option<Value>,
	pub reply_to: Option<String>,
	pub subject: String,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub raw_message: Option<String>,
	pub status: String,
	pub priority: String,
	pub error_message: Option<String>,
	pub provider: String,
	pub provider_message_id: Option<String>,
	pub size: i64,
	#[schema(value_type = Option<Object>)]
	pub headers: Option<Value>,
	#[serde(serialize_with = "ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub sent_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub delivered_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub failed_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub updated_at: NaiveDateTime,
	pub attachments: Vec<EmailAttachment>,
	pub events: Vec<EmailEventRow>,
}

/// The stored `attachments` JSON as typed rows. Entries that do not fit
/// the schema are skipped with a warning rather than failing the read.
pub fn stored_attachments(value: Option<Value>) -> Vec<EmailAttachment> {
	indexed_attachments(value)
		.into_iter()
		.map(|(_, attachment)| attachment)
		.collect()
}

/// [`stored_attachments`] with each entry's position in the stored array,
/// counting the skipped ones. That position is the last-resort match against
/// the MIME parts (as TS's `findIndex` over the raw array), so a malformed
/// entry must not shift the ones after it.
pub fn indexed_attachments(value: Option<Value>) -> Vec<(usize, EmailAttachment)> {
	let Some(Value::Array(items)) = value else {
		return Vec::new();
	};
	items
		.into_iter()
		.enumerate()
		.filter_map(|(i, item)| match serde_json::from_value(item) {
			Ok(attachment) => Some((i, attachment)),
			Err(error) => {
				tracing::warn!(error = %error, "Skipping malformed email_log attachment entry");
				None
			}
		})
		.collect()
}

/// `withRealSizes`: replaces each stored `size` with the byte length found
/// in the raw MIME (stored sizes can be the base64 length). Takes
/// [`indexed_attachments`] so the order fallback uses stored positions.
pub fn with_real_sizes(
	attachments: Vec<(usize, EmailAttachment)>,
	parsed: &[ParsedAttachment],
) -> Vec<EmailAttachment> {
	attachments
		.into_iter()
		.map(|(i, mut attachment)| {
			let meta = StoredAttachmentMeta {
				filename: &attachment.filename,
				content_id: attachment.content_id.as_ref().and_then(|c| c.as_deref()),
			};
			if let Some(index) = match_attachment(parsed, meta, i) {
				attachment.size = parsed[index].bytes.len() as i64;
			}
			attachment
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn parsed(filename: &str, cid: Option<&str>, len: usize) -> ParsedAttachment {
		ParsedAttachment {
			filename: filename.into(),
			content_type: "application/pdf".into(),
			content_id: cid.map(Into::into),
			bytes: vec![0; len],
		}
	}

	#[test]
	fn real_sizes_match_by_name_then_cid_then_order() {
		let stored = stored_attachments(Some(json!([
			{ "id": "a", "filename": "a.pdf", "contentType": "application/pdf", "size": 100 },
			{ "id": "b", "filename": "x.png", "contentType": "image/png", "size": 100, "contentId": "cid-b" },
			{ "id": "c", "filename": "nope", "contentType": "text/plain", "size": 100 },
			{ "bad": true },
		])));
		assert_eq!(stored.len(), 3);
		let parts = [
			parsed("b.png", Some("cid-b"), 2),
			parsed("a.pdf", None, 1),
			parsed("c.txt", None, 3),
		];
		let indexed = stored.into_iter().enumerate().collect();
		let sized = with_real_sizes(indexed, &parts);
		assert_eq!(
			sized.iter().map(|a| a.size).collect::<Vec<_>>(),
			vec![1, 2, 3]
		);
		let unchanged = with_real_sizes(sized.into_iter().enumerate().collect(), &[]);
		assert_eq!(unchanged[0].size, 1);
		assert!(stored_attachments(None).is_empty());
		assert!(stored_attachments(Some(json!({}))).is_empty());
	}

	#[test]
	fn positions_count_malformed_entries() {
		let indexed = indexed_attachments(Some(json!([
			{ "bad": true },
			{ "id": "a", "filename": "x.bin", "contentType": "application/octet-stream", "size": 9 },
		])));
		assert_eq!(indexed.len(), 1);
		assert_eq!(indexed[0].0, 1);
		// The stored name matches no part, so the position picks part 1.
		let parts = [parsed("one.bin", None, 5), parsed("two.bin", None, 7)];
		let sized = with_real_sizes(indexed, &parts);
		assert_eq!(sized[0].size, 7);
	}

	#[test]
	fn event_serializes_type() {
		let at = chrono::NaiveDate::from_ymd_opt(2026, 1, 2)
			.unwrap()
			.and_hms_opt(3, 4, 5)
			.unwrap();
		let event = EmailEventRow {
			id: "ev_1".into(),
			kind: "delivered".into(),
			metadata: None,
			created_at: at,
		};
		assert_eq!(
			serde_json::to_value(&event).unwrap(),
			json!({ "id": "ev_1", "type": "delivered", "metadata": null, "createdAt": "2026-01-02T03:04:05.000Z" })
		);
	}
}
