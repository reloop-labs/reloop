//! `MailModel.draftItem` / `draftAttachmentItem`, the request bodies of
//! `drafts.routes.ts` and the `compose_draft` row.

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::de;
use crate::models::iso_naive;

/// `draftKindSchema`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftKind {
	Compose,
	Reply,
	ReplyAll,
	Forward,
}

impl DraftKind {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Compose => "compose",
			Self::Reply => "reply",
			Self::ReplyAll => "reply_all",
			Self::Forward => "forward",
		}
	}
}

/// `draftAttachmentSchema` / `MailModel.draftAttachmentItem`, in schema
/// order. Stored as given in the `attachments` jsonb column.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DraftAttachment {
	#[serde(
		default,
		deserialize_with = "de::present",
		skip_serializing_if = "Option::is_none"
	)]
	pub id: Option<String>,
	#[serde(
		default,
		deserialize_with = "de::present",
		skip_serializing_if = "Option::is_none"
	)]
	pub filename: Option<String>,
	#[serde(
		default,
		deserialize_with = "de::present",
		skip_serializing_if = "Option::is_none"
	)]
	pub path: Option<String>,
	#[serde(
		default,
		deserialize_with = "de::present",
		skip_serializing_if = "Option::is_none"
	)]
	pub url: Option<String>,
	#[serde(
		default,
		deserialize_with = "de::present",
		skip_serializing_if = "Option::is_none"
	)]
	pub content_type: Option<String>,
	#[serde(
		default,
		deserialize_with = "de::present",
		skip_serializing_if = "Option::is_none"
	)]
	pub size: Option<String>,
}

impl DraftAttachment {
	/// A stored attachment as the response schema keeps it: its string
	/// fields (anything else in the jsonb is dropped).
	fn from_stored(value: &Value) -> Self {
		let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
		Self {
			id: text("id"),
			filename: text("filename"),
			path: text("path"),
			url: text("url"),
			content_type: text("content_type"),
			size: text("size"),
		}
	}
}

/// A `compose_draft` row (`kind::text`; jsonb columns as JSON).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DraftRow {
	pub id: String,
	pub organization_id: String,
	pub mailbox_id: String,
	pub kind: String,
	pub thread_id: Option<String>,
	pub in_reply_to_message_id: Option<String>,
	pub to: Value,
	pub cc: Value,
	pub bcc: Value,
	pub subject: String,
	pub html: String,
	pub text: String,
	pub attachments: Value,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// `MailModel.draftItem`, in schema order.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DraftItem {
	pub id: String,
	pub organization_id: String,
	pub mailbox_id: String,
	pub kind: String,
	pub thread_id: Option<String>,
	pub in_reply_to_message_id: Option<String>,
	pub to: Vec<String>,
	pub cc: Vec<String>,
	pub bcc: Vec<String>,
	pub subject: String,
	pub html: String,
	pub text: String,
	pub attachments: Vec<DraftAttachment>,
	pub created_at: String,
	pub updated_at: String,
}

fn strings(value: &Value) -> Vec<String> {
	value
		.as_array()
		.map(|items| {
			items
				.iter()
				.filter_map(Value::as_str)
				.map(str::to_string)
				.collect()
		})
		.unwrap_or_default()
}

impl From<DraftRow> for DraftItem {
	fn from(row: DraftRow) -> Self {
		Self {
			id: row.id,
			organization_id: row.organization_id,
			mailbox_id: row.mailbox_id,
			kind: row.kind,
			thread_id: row.thread_id,
			in_reply_to_message_id: row.in_reply_to_message_id,
			to: strings(&row.to),
			cc: strings(&row.cc),
			bcc: strings(&row.bcc),
			subject: row.subject,
			html: row.html,
			text: row.text,
			attachments: row
				.attachments
				.as_array()
				.map(|items| items.iter().map(DraftAttachment::from_stored).collect())
				.unwrap_or_default(),
			created_at: iso_naive(&row.created_at),
			updated_at: iso_naive(&row.updated_at),
		}
	}
}

/// `GET /v1/drafts` query.
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ListDraftsQuery {
	pub mailbox_id: Option<String>,
	pub thread_id: Option<String>,
	pub kind: Option<DraftKind>,
}

/// `draftBodyFields` plus `mailboxId` (required on create, optional on
/// update). `thread_id` / `in_reply_to_message_id`: `None` absent,
/// `Some(None)` null.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DraftBody {
	#[serde(default, deserialize_with = "de::present")]
	pub mailbox_id: Option<String>,
	#[serde(default, deserialize_with = "de::present")]
	pub to: Option<Vec<String>>,
	#[serde(default, deserialize_with = "de::present")]
	pub cc: Option<Vec<String>>,
	#[serde(default, deserialize_with = "de::present")]
	pub bcc: Option<Vec<String>>,
	#[serde(default, deserialize_with = "de::present")]
	pub subject: Option<String>,
	#[serde(default, deserialize_with = "de::present")]
	pub html: Option<String>,
	#[serde(default, deserialize_with = "de::present")]
	pub text: Option<String>,
	#[serde(default, deserialize_with = "de::present")]
	pub attachments: Option<Vec<DraftAttachment>>,
	#[serde(default, deserialize_with = "de::present")]
	pub kind: Option<DraftKind>,
	#[serde(default, deserialize_with = "de::nullable")]
	#[schema(value_type = Option<String>)]
	pub thread_id: Option<Option<String>>,
	#[serde(default, deserialize_with = "de::nullable")]
	#[schema(value_type = Option<String>)]
	pub in_reply_to_message_id: Option<Option<String>>,
}

#[cfg(test)]
mod tests {
	use chrono::DateTime;
	use serde_json::json;

	use super::*;
	use crate::extract::parse_json;

	#[test]
	fn draft_item_keeps_schema_order_and_drops_unknown_attachment_fields() {
		let at = DateTime::parse_from_rfc3339("2026-01-02T03:04:05.678912Z")
			.unwrap()
			.naive_utc();
		let row = DraftRow {
			id: "cdrft_1".into(),
			organization_id: "org_1".into(),
			mailbox_id: "mbx_1".into(),
			kind: "reply_all".into(),
			thread_id: None,
			in_reply_to_message_id: Some("msg_1".into()),
			to: json!(["a@b.com"]),
			cc: json!([]),
			bcc: json!([]),
			subject: "Hi".into(),
			html: "".into(),
			text: "".into(),
			attachments: json!([{"size": "10", "filename": "a.pdf", "extra": 1}]),
			created_at: at,
			updated_at: at,
		};
		assert_eq!(
			serde_json::to_string(&DraftItem::from(row)).unwrap(),
			concat!(
				r#"{"id":"cdrft_1","organizationId":"org_1","mailboxId":"mbx_1","kind":"reply_all","#,
				r#""threadId":null,"inReplyToMessageId":"msg_1","to":["a@b.com"],"cc":[],"bcc":[],"#,
				r#""subject":"Hi","html":"","text":"","attachments":[{"filename":"a.pdf","size":"10"}],"#,
				r#""createdAt":"2026-01-02T03:04:05.678Z","updatedAt":"2026-01-02T03:04:05.678Z"}"#
			)
		);
	}

	#[test]
	fn bodies_follow_the_typebox_schema() {
		let body: DraftBody = parse_json(
			br#"{"mailboxId":"mbx_1","kind":"forward","threadId":null,"attachments":[{"id":"a","x":1}]}"#,
		)
		.unwrap();
		assert_eq!(body.kind, Some(DraftKind::Forward));
		assert_eq!(body.thread_id, Some(None));
		assert_eq!(body.in_reply_to_message_id, None);
		assert_eq!(body.attachments.unwrap()[0].id.as_deref(), Some("a"));
		for bad in [
			br#"{"kind":"draft"}"#.as_slice(),
			br#"{"to":"a@b.com"}"#,
			br#"{"subject":null}"#,
			br#"{"attachments":[{"size":10}]}"#,
		] {
			assert_eq!(parse_json::<DraftBody>(bad).unwrap_err().status, 422);
		}
	}
}
