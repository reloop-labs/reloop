//! Request and response bodies of the compose routes (`MailModel` and the
//! routes' `t.Object` bodies), in schema order.

use reloop_service::ApiError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{de::present, extract::field_error};

/// `t.Union([t.String(), t.Array(t.String())])`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(untagged)]
pub enum Recipients {
	One(String),
	Many(Vec<String>),
}

impl Recipients {
	pub fn to_value(&self) -> Value {
		match self {
			Self::One(s) => Value::String(s.clone()),
			Self::Many(list) => Value::from(list.clone()),
		}
	}
}

/// One `attachments` item: every field optional; fields the schema lacks are
/// dropped (Elysia's normalization).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
pub struct SendAttachment {
	#[serde(
		default,
		deserialize_with = "present",
		skip_serializing_if = "Option::is_none"
	)]
	pub content: Option<String>,
	#[serde(
		default,
		deserialize_with = "present",
		skip_serializing_if = "Option::is_none"
	)]
	pub filename: Option<String>,
	#[serde(
		default,
		deserialize_with = "present",
		skip_serializing_if = "Option::is_none"
	)]
	pub path: Option<String>,
	#[serde(
		default,
		deserialize_with = "present",
		skip_serializing_if = "Option::is_none"
	)]
	pub content_type: Option<String>,
	#[serde(
		default,
		deserialize_with = "present",
		skip_serializing_if = "Option::is_none"
	)]
	pub content_id: Option<String>,
}

/// `attachments` as the mail service receives them.
pub fn attachments_value(list: &[SendAttachment]) -> Value {
	serde_json::to_value(list).unwrap_or(Value::Array(Vec::new()))
}

/// `POST /v1/messages/send` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SendMessageBody {
	/// Sender Mailbox ID
	pub mailbox_id: String,
	/// Recipient email address(es)
	pub to: Recipients,
	/// Email subject
	pub subject: String,
	/// Plain text body content
	#[serde(default, deserialize_with = "present")]
	pub text: Option<String>,
	/// HTML body content
	#[serde(default, deserialize_with = "present")]
	pub html: Option<String>,
	/// CC recipient address(es)
	#[serde(default, deserialize_with = "present")]
	pub cc: Option<Recipients>,
	/// BCC recipient address(es)
	#[serde(default, deserialize_with = "present")]
	pub bcc: Option<Recipients>,
	/// Email attachments
	#[serde(default, deserialize_with = "present")]
	pub attachments: Option<Vec<SendAttachment>>,
	/// ISO 8601 datetime to send the email later
	#[serde(default, deserialize_with = "present")]
	pub scheduled_at: Option<String>,
	/// Seconds to wait before sending (default 0 = immediate; set >0 for an undo window)
	#[serde(default, deserialize_with = "present")]
	#[schema(minimum = 0)]
	pub undo_window_seconds: Option<f64>,
}

impl SendMessageBody {
	/// What the types cannot express: `undoWindowSeconds` `minimum: 0`.
	pub fn validate(&self) -> Result<(), ApiError> {
		if self.undo_window_seconds.is_some_and(|s| s < 0.0) {
			return Err(ApiError::validation(
				"body",
				vec![field_error(
					"/undoWindowSeconds",
					"Expected number to be greater or equal to 0",
				)],
			));
		}
		Ok(())
	}
}

/// `POST /v1/messages/{id}/reply` body.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplyBody {
	/// Plain text body content
	#[serde(default, deserialize_with = "present")]
	pub text: Option<String>,
	/// HTML body content
	#[serde(default, deserialize_with = "present")]
	pub html: Option<String>,
	/// Override To recipient address(es)
	#[serde(default, deserialize_with = "present")]
	pub to: Option<Recipients>,
	/// CC recipient address(es)
	#[serde(default, deserialize_with = "present")]
	pub cc: Option<Recipients>,
	/// BCC recipient address(es)
	#[serde(default, deserialize_with = "present")]
	pub bcc: Option<Recipients>,
	/// Conversation thread to append this reply to
	#[serde(default, deserialize_with = "present")]
	pub thread_id: Option<String>,
	/// Email attachments
	#[serde(default, deserialize_with = "present")]
	pub attachments: Option<Vec<SendAttachment>>,
}

/// `POST /v1/messages/{id}/reply-all` body (same fields; `cc` overrides the
/// copied recipients).
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplyAllBody {
	/// Plain text body content
	#[serde(default, deserialize_with = "present")]
	pub text: Option<String>,
	/// HTML body content
	#[serde(default, deserialize_with = "present")]
	pub html: Option<String>,
	/// Override To recipient address(es)
	#[serde(default, deserialize_with = "present")]
	pub to: Option<Recipients>,
	/// Override CC recipient address(es)
	#[serde(default, deserialize_with = "present")]
	pub cc: Option<Recipients>,
	/// BCC recipient address(es)
	#[serde(default, deserialize_with = "present")]
	pub bcc: Option<Recipients>,
	/// Conversation thread to append this reply to
	#[serde(default, deserialize_with = "present")]
	pub thread_id: Option<String>,
	/// Email attachments
	#[serde(default, deserialize_with = "present")]
	pub attachments: Option<Vec<SendAttachment>>,
}

/// `include_attachments`: `true` (default) for all, `false` for none, or a
/// list of attachment ids.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum IncludeAttachments {
	Flag(bool),
	Ids(Vec<String>),
}

/// `POST /v1/messages/{id}/forward` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ForwardBody {
	/// Recipient email address(es)
	pub to: Recipients,
	/// Plain text body context prefix
	#[serde(default, deserialize_with = "present")]
	pub text: Option<String>,
	/// HTML body context prefix
	#[serde(default, deserialize_with = "present")]
	pub html: Option<String>,
	/// CC recipient address(es)
	#[serde(default, deserialize_with = "present")]
	pub cc: Option<Recipients>,
	/// BCC recipient address(es)
	#[serde(default, deserialize_with = "present")]
	pub bcc: Option<Recipients>,
	/// Extra attachments to add to the forward
	#[serde(default, deserialize_with = "present")]
	pub attachments: Option<Vec<SendAttachment>>,
	/// Original attachments to include: true (default) for all, false for none, or a list of attachment IDs. Images embedded in the body are always included.
	#[serde(default, deserialize_with = "present")]
	pub include_attachments: Option<IncludeAttachments>,
}

/// `MailModel.sendEmailResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SendEmailResponse {
	/// Whether the email was sent successfully
	pub success: bool,
	/// Unique message ID
	pub message_id: String,
	/// Email status
	pub status: String,
	/// Timestamp when email was sent
	pub timestamp: String,
	/// Email log database ID
	pub id: String,
}

impl SendEmailResponse {
	/// The mail service's answer through Elysia's response normalization:
	/// the schema's fields in its order, others dropped; a body that does
	/// not fit the schema fails response validation (422).
	pub fn from_mail_service(value: Value) -> Result<Self, ApiError> {
		// TypeBox checks every property of the schema in order and reports
		// each failure ("Expected boolean" / "Expected string", missing or
		// of the wrong type).
		let Some(object) = value.as_object() else {
			return Err(ApiError::validation(
				"response",
				vec![field_error("/", "Expected object")],
			));
		};
		let errors: Vec<_> = [
			("success", true),
			("messageId", false),
			("status", false),
			("timestamp", false),
			("id", false),
		]
		.into_iter()
		.filter_map(|(field, boolean)| {
			let value = object.get(field);
			let fits = if boolean {
				value.is_some_and(Value::is_boolean)
			} else {
				value.is_some_and(Value::is_string)
			};
			(!fits).then(|| {
				let message = match (boolean, value) {
					(true, _) => "Expected boolean".to_string(),
					(false, None) => {
						format!("Expected property '{field}' to be string but found: undefined")
					}
					(false, Some(_)) => "Expected string".to_string(),
				};
				field_error(format!("/{field}"), message)
			})
		})
		.collect();
		if !errors.is_empty() {
			return Err(ApiError::validation("response", errors));
		}
		serde_json::from_value(value).map_err(ApiError::internal)
	}
}

/// `MailModel.pendingSendResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PendingSendResponse {
	pub success: bool,
	/// Always `true`.
	pub pending: bool,
	pub id: String,
	pub send_at: String,
	pub message_id: String,
}

/// `MailModel.sendEmailOrPendingResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(untagged)]
pub enum SendOrPendingResponse {
	Sent(SendEmailResponse),
	Pending(PendingSendResponse),
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::extract::parse_json;

	#[test]
	fn send_body_follows_the_typebox_schema() {
		let body: SendMessageBody = parse_json(
			br#"{"mailboxId":"mbx_1","to":["a@b.c"],"subject":"Hi","extra":1,
			"attachments":[{"filename":"a.txt","size":3}],"undoWindowSeconds":1.5}"#,
		)
		.unwrap();
		assert_eq!(body.to, Recipients::Many(vec!["a@b.c".into()]));
		assert_eq!(
			attachments_value(body.attachments.as_deref().unwrap()),
			json!([{ "filename": "a.txt" }])
		);
		assert_eq!(body.undo_window_seconds, Some(1.5));
		body.validate().unwrap();

		let negative: SendMessageBody =
			parse_json(br#"{"mailboxId":"m","to":"a@b.c","subject":"s","undoWindowSeconds":-1}"#)
				.unwrap();
		let error = negative.validate().unwrap_err();
		assert_eq!(error.status.as_u16(), 422);
		assert_eq!(
			error.body.errors.as_ref().unwrap()[0].path,
			"/undoWindowSeconds"
		);

		let missing = parse_json::<SendMessageBody>(br#"{"mailboxId":"m","to":"a"}"#).unwrap_err();
		assert_eq!(missing.body.errors.as_ref().unwrap()[0].path, "/subject");

		let null_cc =
			parse_json::<SendMessageBody>(br#"{"mailboxId":"m","to":"a","subject":"s","cc":null}"#)
				.unwrap_err();
		assert_eq!(null_cc.status.as_u16(), 422);

		let number_to = parse_json::<SendMessageBody>(br#"{"mailboxId":"m","to":5,"subject":"s"}"#)
			.unwrap_err();
		assert_eq!(number_to.body.errors.as_ref().unwrap()[0].path, "/to");
	}

	#[test]
	fn forward_include_attachments_is_a_flag_or_ids() {
		let all: ForwardBody = parse_json(br#"{"to":"a@b.c"}"#).unwrap();
		assert_eq!(all.include_attachments, None);
		let none: ForwardBody = parse_json(br#"{"to":"a","include_attachments":false}"#).unwrap();
		assert_eq!(
			none.include_attachments,
			Some(IncludeAttachments::Flag(false))
		);
		let ids: ForwardBody =
			parse_json(br#"{"to":"a","include_attachments":["att_1"]}"#).unwrap();
		assert_eq!(
			ids.include_attachments,
			Some(IncludeAttachments::Ids(vec!["att_1".into()]))
		);
	}

	#[test]
	fn mail_service_answer_is_normalized_to_the_schema() {
		let out = SendEmailResponse::from_mail_service(json!({
			"id": "el_1", "extra": true, "timestamp": "t", "status": "queued",
			"messageId": "m", "success": true
		}))
		.unwrap();
		assert_eq!(
			serde_json::to_string(&SendOrPendingResponse::Sent(out)).unwrap(),
			r#"{"success":true,"messageId":"m","status":"queued","timestamp":"t","id":"el_1"}"#
		);
		let error = SendEmailResponse::from_mail_service(json!({"success": true})).unwrap_err();
		assert_eq!(error.status.as_u16(), 422);
		// Every failing property, in schema order, as TypeBox lists them.
		let error =
			SendEmailResponse::from_mail_service(json!({"ok": true, "status": 1})).unwrap_err();
		let errors: Vec<_> = error
			.body
			.errors
			.unwrap()
			.into_iter()
			.map(|e| (e.path, e.message))
			.collect();
		assert_eq!(
			errors,
			[
				("/success".into(), "Expected boolean".into()),
				(
					"/messageId".into(),
					"Expected property 'messageId' to be string but found: undefined".into()
				),
				("/status".into(), "Expected string".into()),
				(
					"/timestamp".into(),
					"Expected property 'timestamp' to be string but found: undefined".into()
				),
				(
					"/id".into(),
					"Expected property 'id' to be string but found: undefined".into()
				),
			] as [(String, String); 5]
		);

		let pending = SendOrPendingResponse::Pending(PendingSendResponse {
			success: true,
			pending: true,
			id: "pout_1".into(),
			send_at: "2026-01-01T00:00:00.000Z".into(),
			message_id: "pout_1".into(),
		});
		assert_eq!(
			serde_json::to_string(&pending).unwrap(),
			r#"{"success":true,"pending":true,"id":"pout_1","sendAt":"2026-01-01T00:00:00.000Z","messageId":"pout_1"}"#
		);
	}
}
