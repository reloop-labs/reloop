//! Request and response bodies of the messages routes. Responses list
//! exactly their TS 200 schema's fields, in its order (Elysia normalized
//! every response against it).

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Number;
use utoipa::ToSchema;

use super::errors;
use reloop_service::ApiResult;

use crate::{js, outbound_attachments::OutboundAttachment};

// ─── Requests ────────────────────────────────────────────────────────

/// `t.Boolean()` that may be absent but not `null` (serde's `Option<bool>`
/// would take `null` as absent; TypeBox rejects it).
fn present_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<bool>, D::Error> {
	bool::deserialize(deserializer).map(Some)
}

/// `PATCH /v1/messages/{id}` body. Unknown fields are dropped, as Elysia's
/// normalization did.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMessageBody {
	/// Read status of the message
	#[serde(default, deserialize_with = "present_bool")]
	pub is_read: Option<bool>,
	/// Starred status of the message
	#[serde(default, deserialize_with = "present_bool")]
	pub is_starred: Option<bool>,
	/// Spam status of the message
	#[serde(default, deserialize_with = "present_bool")]
	pub is_spam: Option<bool>,
}

/// `PATCH /v1/messages/{id}/read` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MarkReadBody {
	/// Whether to mark the message as read
	pub is_read: bool,
}

/// `PATCH /v1/messages/{id}/star` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToggleStarBody {
	/// Whether to star the message
	pub is_starred: bool,
}

/// `POST /v1/messages/batch` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct BatchGetMessagesBody {
	/// Message IDs (at most 100)
	pub ids: Vec<String>,
}

/// `t.Array(..., { maxItems: 100 })`.
pub const BATCH_MAX_IDS: usize = 100;

/// `GET /v1/messages` query, as raw strings; [`ListMessagesQuery::parse`]
/// applies the TypeBox rules.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListMessagesQueryRaw {
	pub mailbox_id: Option<String>,
	pub limit: Option<String>,
	pub offset: Option<String>,
	pub q: Option<String>,
	pub is_spam: Option<String>,
}

/// The validated `GET /v1/messages` query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListMessagesQuery {
	pub mailbox_id: Option<String>,
	/// `slice(offset, offset + limit)`'s bounds, from the raw numbers (JS
	/// adds before it truncates), as `ThreadListQuery` does.
	pub start: i64,
	pub end: i64,
	pub q: Option<String>,
	pub is_spam: Option<bool>,
}

/// `t.Numeric({ default: 100, maximum: 200 })`.
pub const LIST_LIMIT_DEFAULT: i64 = 100;
pub const LIST_LIMIT_MAX: f64 = 200.0;

impl ListMessagesQueryRaw {
	/// TypeBox / Elysia: `limit` and `offset` are numeric strings (`+value`
	/// not NaN), `limit` at most 200, `isSpam` is `true` or `false`.
	pub fn parse(self) -> ApiResult<ListMessagesQuery> {
		let limit = match self.limit.as_deref() {
			None => LIST_LIMIT_DEFAULT as f64,
			Some(raw) => bounded(numeric("/limit", raw)?, Some(LIST_LIMIT_MAX))?,
		};
		let offset = match self.offset.as_deref() {
			None => 0.0,
			Some(raw) => bounded(numeric("/offset", raw)?, None)?,
		};
		let is_spam = match self.is_spam.as_deref() {
			None => None,
			Some("true") => Some(true),
			Some("false") => Some(false),
			Some(_) => {
				return Err(errors::invalid("query", "/isSpam", "Expected boolean"));
			}
		};
		Ok(ListMessagesQuery {
			mailbox_id: self.mailbox_id,
			start: js::slice_index(offset),
			end: js::slice_index(offset + limit),
			q: self.q,
			is_spam,
		})
	}
}

/// The decoded number against `t.Number({ maximum })`. Elysia reports these
/// failures, after `t.Numeric` decoded the string, as a "property" error at
/// the root: `Infinity` is not a TypeBox number, and the bound comes next.
fn bounded(n: f64, maximum: Option<f64>) -> ApiResult<f64> {
	if !n.is_finite() {
		return Err(errors::invalid("property", "/", "Expected number"));
	}
	match maximum {
		Some(max) if n > max => Err(errors::invalid(
			"property",
			"/",
			&format!("Expected number to be less or equal to {max}"),
		)),
		_ => Ok(n),
	}
}

fn numeric(path: &str, raw: &str) -> ApiResult<f64> {
	// `!!value && !isNaN(+value)`: an empty string is not numeric.
	Some(raw)
		.filter(|raw| !raw.is_empty())
		.and_then(js::number)
		.ok_or_else(|| errors::invalid("query", path, "Expected number"))
}

/// `GET /v1/messages/sent` query.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListSentMessagesQuery {
	pub mailbox_id: Option<String>,
	pub q: Option<String>,
}

/// `GET /v1/messages/{id}/attachments/{attachmentId}/content` query.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AttachmentContentQuery {
	pub inline: Option<String>,
}

// ─── Responses ───────────────────────────────────────────────────────

/// `MailModel.messageAttachmentResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageAttachmentResponse {
	pub id: String,
	pub filename: String,
	pub content_type: String,
	#[schema(value_type = f64)]
	pub size: Number,
	pub storage_path: String,
	pub content_disposition: Option<String>,
	pub content_id: Option<String>,
	/// Relative URL that returns the attachment bytes (same auth as this endpoint)
	pub download_url: String,
	pub created_at: String,
}

/// One entry of `GET /v1/messages/sent`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SentMessage {
	pub id: String,
	pub message_id: String,
	pub organization_id: String,
	pub domain_id: String,
	pub from_email: String,
	pub from_name: Option<String>,
	#[schema(value_type = Vec<String>)]
	pub to_emails: Vec<serde_json::Value>,
	#[schema(value_type = Vec<String>)]
	pub cc_emails: Vec<serde_json::Value>,
	#[schema(value_type = Vec<String>)]
	pub bcc_emails: Vec<serde_json::Value>,
	pub subject: String,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub status: String,
	pub error_message: Option<String>,
	pub created_at: String,
	pub thread_id: Option<String>,
	pub is_starred: bool,
	pub attachments: Vec<OutboundAttachment>,
}

/// The fields `updateMessageController` changed (`data` without `id`), in
/// the body schema's order, then `status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageChanges {
	#[serde(skip_serializing_if = "Option::is_none")]
	pub is_read: Option<bool>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub is_starred: Option<bool>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub is_spam: Option<bool>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub status: Option<&'static str>,
}

/// The `message_updated` WebSocket event.
#[derive(Debug, Clone, Serialize)]
pub struct MessageUpdatedEvent<'a> {
	#[serde(rename = "type")]
	pub kind: &'static str,
	pub data: MessageUpdatedData<'a>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageUpdatedData<'a> {
	pub id: &'a str,
	pub thread_id: String,
	#[serde(flatten)]
	pub changes: &'a MessageChanges,
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::extract::{parse_json, parse_query};

	#[test]
	fn list_query_defaults_and_limits() {
		let q = parse_query::<ListMessagesQueryRaw>("")
			.unwrap()
			.parse()
			.unwrap();
		assert_eq!((q.start, q.end, q.is_spam), (0, 100, None));
		let q = parse_query::<ListMessagesQueryRaw>("limit=200&offset=1.9&isSpam=true&q=hi")
			.unwrap()
			.parse()
			.unwrap();
		assert_eq!((q.start, q.end, q.is_spam), (1, 201, Some(true)));
		assert_eq!(q.q.as_deref(), Some("hi"));
		for bad in ["limit=201", "limit=abc", "limit=", "offset=nan", "isSpam=1"] {
			let err = parse_query::<ListMessagesQueryRaw>(bad)
				.unwrap()
				.parse()
				.unwrap_err();
			assert_eq!(err.status, 422, "{bad}");
		}
		// Elysia: a decoded value that fails `t.Number` (not finite, over the
		// maximum) is a "property" error at the root; a bad string is a
		// "query" error at the parameter.
		for (bad, on, path) in [
			("limit=-5&offset=Infinity", "property", "/"),
			("limit=-Infinity", "property", "/"),
			("limit=201", "property", "/"),
			("limit=abc", "query", "/limit"),
		] {
			let err = parse_query::<ListMessagesQueryRaw>(bad)
				.unwrap()
				.parse()
				.unwrap_err();
			assert_eq!(err.body.errors.as_ref().unwrap()[0].path, path, "{bad}");
			assert_eq!(
				err.body.why.as_deref(),
				Some(format!("The {on} did not match the schema for this endpoint.").as_str()),
				"{bad}"
			);
		}
		let q = parse_query::<ListMessagesQueryRaw>("limit=-5&offset=1e300")
			.unwrap()
			.parse()
			.unwrap();
		assert_eq!(q.start, 9_007_199_254_740_991);
		assert_eq!(q.end, 9_007_199_254_740_991);
		// JS adds the raw numbers before `slice` truncates them.
		for (query, bounds) in [
			("offset=0.5&limit=1.5", (0, 2)),
			("offset=0.9&limit=0.9", (0, 1)),
			("offset=2&limit=-5", (2, -3)),
		] {
			let q = parse_query::<ListMessagesQueryRaw>(query)
				.unwrap()
				.parse()
				.unwrap();
			assert_eq!((q.start, q.end), bounds, "{query}");
		}
	}

	#[test]
	fn update_body_rejects_null_and_drops_unknown_fields() {
		let body: UpdateMessageBody = parse_json(br#"{"isRead":true,"foo":1}"#).unwrap();
		assert_eq!(body.is_read, Some(true));
		assert_eq!(body.is_starred, None);
		assert_eq!(
			parse_json::<UpdateMessageBody>(br#"{"isRead":null}"#)
				.unwrap_err()
				.status,
			422
		);
		assert_eq!(
			parse_json::<MarkReadBody>(br#"{}"#).unwrap_err().status,
			422
		);
	}

	#[test]
	fn message_updated_event_order() {
		let changes = MessageChanges {
			is_read: Some(true),
			is_spam: Some(true),
			status: Some("spam"),
			..Default::default()
		};
		let event = MessageUpdatedEvent {
			kind: "message_updated",
			data: MessageUpdatedData {
				id: "m1",
				thread_id: "t1".into(),
				changes: &changes,
			},
		};
		assert_eq!(
			serde_json::to_string(&event).unwrap(),
			r#"{"type":"message_updated","data":{"id":"m1","threadId":"t1","isRead":true,"isSpam":true,"status":"spam"}}"#
		);
	}
}
