//! Request and response bodies of the inbound routes
//! (`AdminModel.inboundEmailItem`, `inboundEmailDetail`).

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use sqlx::FromRow;
use utoipa::{IntoParams, ToSchema};

/// `inbound_email.status` values; any other `status` filter is ignored, as
/// in TS.
pub const INBOUND_STATUSES: &[&str] = &[
	"received",
	"processing",
	"delivered",
	"spam",
	"rejected",
	"failed",
];

/// `GET /v1/inbound` query.
#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
	/// 1-200, default 50.
	pub limit: Option<i64>,
	/// 0-10000, default 0.
	pub offset: Option<i64>,
	/// Matches sender, subject, recipients or mailbox address (at most 200
	/// characters).
	pub q: Option<String>,
	/// One of `received`, `processing`, `delivered`, `spam`, `rejected`,
	/// `failed`; anything else is ignored.
	pub status: Option<String>,
	pub organization_id: Option<String>,
}

/// A `real` column as JS printed it: the shortest decimal that round-trips
/// the `f32` (`0.1`, not `0.10000000149011612`).
fn real<S: Serializer>(value: &Option<f32>, serializer: S) -> Result<S::Ok, S::Error> {
	match value {
		Some(v) => {
			let widened: f64 = v.to_string().parse().unwrap_or(f64::from(*v));
			serializer.serialize_f64(widened)
		}
		None => serializer.serialize_none(),
	}
}

/// `AdminModel.inboundAttachmentItem`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InboundAttachment {
	pub id: String,
	pub filename: String,
	pub content_type: String,
	pub size: i32,
	pub content_disposition: Option<String>,
	pub content_id: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct AttachmentRow {
	pub inbound_email_id: String,
	pub id: String,
	pub filename: String,
	pub content_type: String,
	pub size: i32,
	pub content_disposition: Option<String>,
	pub content_id: Option<String>,
}

impl From<AttachmentRow> for InboundAttachment {
	fn from(row: AttachmentRow) -> Self {
		Self {
			id: row.id,
			filename: row.filename,
			content_type: row.content_type,
			size: row.size,
			content_disposition: row.content_disposition,
			content_id: row.content_id,
		}
	}
}

#[derive(Debug, Clone, FromRow)]
pub struct InboundItemRow {
	pub id: String,
	pub organization_id: String,
	pub organization_name: Option<String>,
	pub mailbox_id: String,
	pub mailbox_email: Option<String>,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	pub subject: Option<String>,
	pub status: String,
	pub is_spam: bool,
	pub spam_score: Option<f32>,
	pub size: i64,
	pub created_at: NaiveDateTime,
}

/// `AdminModel.inboundEmailItem`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InboundEmailItem {
	pub id: String,
	pub organization_id: String,
	pub organization_name: Option<String>,
	pub mailbox_id: String,
	pub mailbox_email: Option<String>,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	pub subject: Option<String>,
	pub status: String,
	pub is_spam: bool,
	#[serde(serialize_with = "real")]
	#[schema(value_type = Option<f64>)]
	pub spam_score: Option<f32>,
	pub size: i64,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	pub attachments: Vec<InboundAttachment>,
}

impl InboundEmailItem {
	pub fn new(row: InboundItemRow, attachments: Vec<InboundAttachment>) -> Self {
		Self {
			id: row.id,
			organization_id: row.organization_id,
			organization_name: row.organization_name,
			mailbox_id: row.mailbox_id,
			mailbox_email: row.mailbox_email,
			from_email: row.from_email,
			from_name: row.from_name,
			to_emails: row.to_emails,
			subject: row.subject,
			status: row.status,
			is_spam: row.is_spam,
			spam_score: row.spam_score,
			size: row.size,
			created_at: row.created_at,
			attachments,
		}
	}
}

/// `AdminModel.inboundEmailsResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct InboundEmailsResponse {
	pub items: Vec<InboundEmailItem>,
	pub total: i64,
}

#[derive(Debug, Clone, FromRow)]
pub struct InboundDetailRow {
	pub id: String,
	pub mailbox_id: String,
	pub mailbox_email: Option<String>,
	pub mailbox_display_name: Option<String>,
	pub organization_id: String,
	pub organization_name: Option<String>,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	pub cc_emails: Option<Value>,
	pub bcc_emails: Option<Value>,
	pub reply_to: Option<String>,
	pub subject: Option<String>,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub snippet: Option<String>,
	pub raw_message: Option<String>,
	pub size: i64,
	pub status: String,
	pub is_read: bool,
	pub is_starred: bool,
	pub is_spam: bool,
	pub spam_score: Option<f32>,
	pub message_id: Option<String>,
	pub thread_id: Option<String>,
	pub in_reply_to: Option<String>,
	pub headers: Option<Value>,
	pub date: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
}

/// `AdminModel.inboundEmailDetail`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InboundEmailDetail {
	pub id: String,
	pub mailbox_id: String,
	pub mailbox_email: Option<String>,
	pub mailbox_display_name: Option<String>,
	pub organization_id: String,
	pub organization_name: Option<String>,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	#[schema(value_type = Option<Object>)]
	pub cc_emails: Option<Value>,
	#[schema(value_type = Option<Object>)]
	pub bcc_emails: Option<Value>,
	pub reply_to: Option<String>,
	/// `""` when the message had none.
	pub subject: String,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub snippet: Option<String>,
	pub raw_message: Option<String>,
	pub size: i64,
	pub status: String,
	pub is_read: bool,
	pub is_starred: bool,
	pub is_spam: bool,
	#[serde(serialize_with = "real")]
	#[schema(value_type = Option<f64>)]
	pub spam_score: Option<f32>,
	pub message_id: Option<String>,
	pub thread_id: Option<String>,
	pub in_reply_to: Option<String>,
	#[schema(value_type = Option<Object>)]
	pub headers: Option<Value>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub date: Option<NaiveDateTime>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	pub attachments: Vec<InboundAttachment>,
}

impl InboundEmailDetail {
	pub fn new(row: InboundDetailRow, attachments: Vec<InboundAttachment>) -> Self {
		Self {
			id: row.id,
			mailbox_id: row.mailbox_id,
			mailbox_email: row.mailbox_email,
			mailbox_display_name: row.mailbox_display_name,
			organization_id: row.organization_id,
			organization_name: row.organization_name,
			from_email: row.from_email,
			from_name: row.from_name,
			to_emails: row.to_emails,
			cc_emails: row.cc_emails.filter(|v| !v.is_null()),
			bcc_emails: row.bcc_emails.filter(|v| !v.is_null()),
			reply_to: row.reply_to,
			subject: row.subject.unwrap_or_default(),
			text_body: row.text_body,
			html_body: row.html_body,
			snippet: row.snippet,
			raw_message: row.raw_message,
			size: row.size,
			status: row.status,
			is_read: row.is_read,
			is_starred: row.is_starred,
			is_spam: row.is_spam,
			spam_score: row.spam_score,
			message_id: row.message_id,
			thread_id: row.thread_id,
			in_reply_to: row.in_reply_to,
			headers: row.headers.filter(|v| !v.is_null()),
			date: row.date,
			created_at: row.created_at,
			attachments,
		}
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn real_columns_print_like_js() {
		#[derive(Serialize)]
		struct S {
			#[serde(serialize_with = "real")]
			v: Option<f32>,
		}
		assert_eq!(
			serde_json::to_value(S { v: Some(0.1) }).unwrap(),
			json!({ "v": 0.1 })
		);
		assert_eq!(
			serde_json::to_value(S { v: Some(5.0) }).unwrap(),
			json!({ "v": 5.0 })
		);
		assert_eq!(
			serde_json::to_value(S { v: None }).unwrap(),
			json!({ "v": null })
		);
	}
}
