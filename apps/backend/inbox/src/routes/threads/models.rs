//! Request and response bodies of the thread routes, in the order of the TS
//! route schemas (Elysia normalized responses to them; see `crate::models`).

use reloop_service::ApiResult;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::{
	attachments::attachment_download_url,
	de::present,
	extract::field_error,
	js,
	mailstore::{
		serialize::{
			AttachmentItem, InboundEmail, OutboundAttachmentItem, OutboundEmail, ThreadItem,
			ThreadMessageEmail, ThreadMessageItem,
		},
		service::{AttachmentInfo, ThreadDetail, ThreadPatchStatus},
		threads::{ThreadAction, ThreadFilter, ThreadListOptions},
	},
	models::iso,
};

// ─── GET /v1/threads ─────────────────────────────────────────────────

/// The `GET /v1/threads` query string as sent; [`ListThreadsQuery::parse`]
/// applies the TypeBox rules.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ListThreadsQuery {
	/// Filter threads by mailbox ID
	pub mailbox_id: Option<String>,
	/// Default 50, maximum 200
	#[param(value_type = Option<f64>)]
	pub limit: Option<String>,
	/// Default 0
	#[param(value_type = Option<f64>)]
	pub offset: Option<String>,
	/// Filter by folder: inbox, archive, trash (omit for all)
	pub folder: Option<String>,
	/// Search subject and preview
	pub q: Option<String>,
	/// Filter by pinned status
	#[param(value_type = Option<bool>)]
	pub is_pinned: Option<String>,
	/// Category filter: primary, alerts (important), person, tag (has labels)
	#[param(value_type = Option<ThreadFilter>)]
	pub filter: Option<String>,
}

/// The validated query.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadListQuery {
	pub mailbox_id: Option<String>,
	pub options: ThreadListOptions,
	/// `slice(offset, offset + limit)`, already truncated as JS `slice` does.
	pub start: i64,
	pub end: i64,
}

/// `t.Numeric`: the `numeric` string format (`!!value && !isNaN(+value)`),
/// then the number must be finite (TypeBox) and within `maximum`.
fn numeric(name: &str, value: &str, maximum: Option<f64>) -> ApiResult<f64> {
	let n = js::number(value).unwrap_or(f64::NAN);
	if value.is_empty() || n.is_nan() {
		return Err(reloop_service::ApiError::validation(
			"query",
			vec![field_error(format!("/{name}"), "Expected a number")],
		));
	}
	// Elysia reports a failure after the string decode as a "property" error
	// at the root: `Infinity` is not a TypeBox number, then the bound.
	let property = |message: String| {
		Err(reloop_service::ApiError::validation(
			"property",
			vec![field_error("/", message)],
		))
	};
	if !n.is_finite() {
		return property("Expected number".into());
	}
	match maximum {
		Some(max) if n > max => property(format!("Expected number to be less or equal to {max}")),
		_ => Ok(n),
	}
}

impl ListThreadsQuery {
	/// The route's `t.Object` query schema: `limit` `t.Numeric({ default: 50,
	/// maximum: 200 })`, `offset` `t.Numeric({ default: 0 })`, `isPinned`
	/// `"true"`/`"false"`, `filter` one of the four categories.
	pub fn parse(self) -> ApiResult<ThreadListQuery> {
		let limit = match self.limit.as_deref() {
			Some(value) => numeric("limit", value, Some(200.0))?,
			None => 50.0,
		};
		let offset = match self.offset.as_deref() {
			Some(value) => numeric("offset", value, None)?,
			None => 0.0,
		};
		let is_pinned = match self.is_pinned.as_deref() {
			None => None,
			Some("true") => Some(true),
			Some("false") => Some(false),
			Some(_) => {
				return Err(reloop_service::ApiError::validation(
					"query",
					vec![field_error("/isPinned", "Expected boolean")],
				));
			}
		};
		let filter = match self.filter.as_deref() {
			None => None,
			Some("primary") => Some(ThreadFilter::Primary),
			Some("alerts") => Some(ThreadFilter::Alerts),
			Some("person") => Some(ThreadFilter::Person),
			Some("tag") => Some(ThreadFilter::Tag),
			Some(_) => {
				return Err(reloop_service::ApiError::validation(
					"query",
					vec![field_error(
						"/filter",
						"Expected one of: primary, alerts, person, tag",
					)],
				));
			}
		};
		Ok(ThreadListQuery {
			mailbox_id: self.mailbox_id,
			options: ThreadListOptions {
				folder: self.folder,
				q: self.q,
				is_pinned,
				filter,
			},
			start: js::slice_index(offset),
			end: js::slice_index(offset + limit),
		})
	}
}

// ─── POST /v1/threads/batch ──────────────────────────────────────────

/// `BatchThreadAction`: every thread action but `close` / `reopen`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum BatchThreadAction {
	Archive,
	Unarchive,
	Trash,
	Restore,
	Star,
	Unstar,
	Read,
	Unread,
	Important,
	Unimportant,
	Spam,
	Unspam,
	Pin,
	Unpin,
}

impl From<BatchThreadAction> for ThreadAction {
	fn from(action: BatchThreadAction) -> Self {
		match action {
			BatchThreadAction::Archive => Self::Archive,
			BatchThreadAction::Unarchive => Self::Unarchive,
			BatchThreadAction::Trash => Self::Trash,
			BatchThreadAction::Restore => Self::Restore,
			BatchThreadAction::Star => Self::Star,
			BatchThreadAction::Unstar => Self::Unstar,
			BatchThreadAction::Read => Self::Read,
			BatchThreadAction::Unread => Self::Unread,
			BatchThreadAction::Important => Self::Important,
			BatchThreadAction::Unimportant => Self::Unimportant,
			BatchThreadAction::Spam => Self::Spam,
			BatchThreadAction::Unspam => Self::Unspam,
			BatchThreadAction::Pin => Self::Pin,
			BatchThreadAction::Unpin => Self::Unpin,
		}
	}
}

/// `POST /v1/threads/batch` body. `ids` holds 1 to 100 entries.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct BatchThreadsBody {
	pub ids: Vec<String>,
	pub action: BatchThreadAction,
}

impl BatchThreadsBody {
	/// `t.Array(t.String(), { minItems: 1, maxItems: 100 })`.
	pub fn validate(&self) -> ApiResult<()> {
		let message = if self.ids.is_empty() {
			"Expected array length to be greater or equal to 1"
		} else if self.ids.len() > 100 {
			"Expected array length to be less or equal to 100"
		} else {
			return Ok(());
		};
		Err(reloop_service::ApiError::validation(
			"body",
			vec![field_error("/ids", message)],
		))
	}
}

/// `POST /v1/threads/batch` 200 schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BatchThreadsResponse {
	pub success: bool,
	pub ids: Vec<String>,
	pub action: String,
}

// ─── PATCH /v1/threads/{id}[/read|/star] ─────────────────────────────

/// `PATCH /v1/threads/{id}` body.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateThreadBody {
	/// Read/unread status of the thread
	#[serde(default, deserialize_with = "present")]
	pub is_read: Option<bool>,
	/// Starred/unstarred status of the thread
	#[serde(default, deserialize_with = "present")]
	pub is_starred: Option<bool>,
	/// Important flag for the thread
	#[serde(default, deserialize_with = "present")]
	pub is_important: Option<bool>,
	/// Pinned status of the thread
	#[serde(default, deserialize_with = "present")]
	pub is_pinned: Option<bool>,
	/// Thread status
	#[serde(default, deserialize_with = "present")]
	pub status: Option<ThreadPatchStatus>,
}

/// `ThreadPatch["status"]` as the API names it.
pub fn patch_status_str(status: ThreadPatchStatus) -> &'static str {
	match status {
		ThreadPatchStatus::Active => "active",
		ThreadPatchStatus::Archived => "archived",
		ThreadPatchStatus::Closed => "closed",
		ThreadPatchStatus::Trash => "trash",
	}
}

/// `PATCH /v1/threads/{id}/read` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MarkThreadReadBody {
	/// Whether to mark the thread as read
	pub is_read: bool,
}

/// `PATCH /v1/threads/{id}/star` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToggleThreadStarBody {
	/// Whether to star the thread
	pub is_starred: bool,
}

// ─── GET /v1/threads/{id} ────────────────────────────────────────────

/// `MailModel.threadDetailResponse` email, inbound member, in schema order.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InboundEmailResponse {
	pub id: String,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	pub cc_emails: Vec<String>,
	pub reply_to: Option<String>,
	pub subject: Option<String>,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub is_read: bool,
	pub is_starred: bool,
	pub attachments: Vec<AttachmentItem>,
	pub created_at: String,
}

/// `MailModel.threadDetailResponse` email, outbound member, in schema order.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutboundEmailResponse {
	pub id: String,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	pub cc_emails: Vec<String>,
	pub bcc_emails: Vec<String>,
	pub subject: Option<String>,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub status: String,
	pub error_message: Option<String>,
	pub sent_at: String,
	pub created_at: String,
	pub attachments: Vec<OutboundAttachmentItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(untagged)]
pub enum ThreadEmailResponse {
	Inbound(InboundEmailResponse),
	Outbound(OutboundEmailResponse),
}

impl From<ThreadMessageEmail> for ThreadEmailResponse {
	fn from(email: ThreadMessageEmail) -> Self {
		match email {
			ThreadMessageEmail::Inbound(InboundEmail {
				id,
				from_email,
				from_name,
				to_emails,
				cc_emails,
				subject,
				text_body,
				html_body,
				created_at,
				reply_to,
				is_read,
				is_starred,
				attachments,
			}) => Self::Inbound(InboundEmailResponse {
				id,
				from_email,
				from_name,
				to_emails,
				cc_emails,
				reply_to,
				subject,
				text_body,
				html_body,
				is_read,
				is_starred,
				attachments,
				created_at,
			}),
			ThreadMessageEmail::Outbound(OutboundEmail {
				id,
				from_email,
				from_name,
				to_emails,
				cc_emails,
				subject,
				text_body,
				html_body,
				created_at,
				bcc_emails,
				status,
				error_message,
				sent_at,
				attachments,
			}) => Self::Outbound(OutboundEmailResponse {
				id,
				from_email,
				from_name,
				to_emails,
				cc_emails,
				bcc_emails,
				subject,
				text_body,
				html_body,
				status,
				error_message,
				sent_at,
				created_at,
				attachments,
			}),
		}
	}
}

/// `MailModel.threadDetailResponse` message, in schema order.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMessageResponse {
	pub id: String,
	pub thread_id: String,
	pub direction: String,
	pub inbound_email_id: Option<String>,
	pub email_log_id: Option<String>,
	pub from_email: String,
	pub from_name: Option<String>,
	pub subject: Option<String>,
	pub preview: Option<String>,
	pub message_at: String,
	pub error_message: Option<String>,
	pub rfc822_message_id: Option<String>,
	pub in_reply_to: Option<String>,
	pub created_at: String,
	pub email: ThreadEmailResponse,
}

impl From<ThreadMessageItem> for ThreadMessageResponse {
	fn from(m: ThreadMessageItem) -> Self {
		Self {
			id: m.id,
			thread_id: m.thread_id,
			direction: m.direction,
			inbound_email_id: m.inbound_email_id,
			email_log_id: m.email_log_id,
			from_email: m.from_email,
			from_name: m.from_name,
			subject: m.subject,
			preview: m.preview,
			message_at: m.message_at,
			error_message: m.error_message,
			rfc822_message_id: m.rfc822_message_id,
			in_reply_to: m.in_reply_to,
			created_at: m.created_at,
			email: m.email.into(),
		}
	}
}

/// `MailModel.threadDetailResponse`: the thread item without `labels` (the
/// schema has none), then `messages`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadDetailResponse {
	pub id: String,
	pub mailbox_id: String,
	pub organization_id: String,
	pub subject: Option<String>,
	pub last_message_preview: Option<String>,
	pub last_message_at: String,
	pub status: String,
	pub message_count: usize,
	pub participants: Vec<String>,
	pub is_read: bool,
	pub is_starred: bool,
	pub is_important: bool,
	pub is_pinned: bool,
	pub pinned_at: Option<String>,
	pub deleted_at: Option<String>,
	pub created_at: String,
	pub updated_at: String,
	pub messages: Vec<ThreadMessageResponse>,
}

impl From<ThreadDetail> for ThreadDetailResponse {
	fn from(detail: ThreadDetail) -> Self {
		let ThreadItem {
			id,
			mailbox_id,
			organization_id,
			subject,
			last_message_preview,
			last_message_at,
			status,
			message_count,
			participants,
			is_read,
			is_starred,
			is_important,
			is_pinned,
			pinned_at,
			labels: _,
			deleted_at,
			created_at,
			updated_at,
		} = detail.thread;
		Self {
			id,
			mailbox_id,
			organization_id,
			subject,
			last_message_preview,
			last_message_at,
			status,
			message_count,
			participants,
			is_read,
			is_starred,
			is_important,
			is_pinned,
			pinned_at,
			deleted_at,
			created_at,
			updated_at,
			messages: detail.messages.into_iter().map(Into::into).collect(),
		}
	}
}

// ─── GET /v1/threads/{id}/attachments/{attachmentId} ─────────────────

/// `MailModel.messageAttachmentResponse`, in schema order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadAttachmentResponse {
	pub id: String,
	pub filename: String,
	pub content_type: String,
	pub size: i64,
	pub storage_path: String,
	pub content_disposition: Option<String>,
	pub content_id: Option<String>,
	/// Relative URL that returns the attachment bytes (same auth as this endpoint)
	pub download_url: String,
	pub created_at: String,
}

impl ThreadAttachmentResponse {
	/// `{ ...attachment, downloadUrl: attachmentDownloadUrl(messageId, id) }`.
	pub fn new(info: AttachmentInfo, message_id: &str) -> Self {
		Self {
			download_url: attachment_download_url(message_id, &info.id),
			id: info.id,
			filename: info.filename,
			content_type: info.content_type,
			size: info.size,
			storage_path: info.storage_path,
			content_disposition: info.content_disposition,
			content_id: info.content_id,
			created_at: iso(&info.created_at),
		}
	}
}

#[cfg(test)]
mod tests {
	use crate::extract::{parse_json, parse_query};

	use super::*;

	fn query(q: &str) -> ApiResult<ThreadListQuery> {
		parse_query::<ListThreadsQuery>(q)?.parse()
	}

	#[test]
	fn list_query_defaults_and_limits() {
		let q = query("").unwrap();
		assert_eq!((q.start, q.end), (0, 50));
		assert_eq!(q.options, ThreadListOptions::default());

		let q = query("limit=200&offset=10&isPinned=true&filter=tag&folder=inbox&q=hi").unwrap();
		assert_eq!((q.start, q.end), (10, 210));
		assert_eq!(q.options.is_pinned, Some(true));
		assert_eq!(q.options.filter, Some(ThreadFilter::Tag));
		assert_eq!(q.options.folder.as_deref(), Some("inbox"));

		// Huge bounds clamp to the safe-integer range, so the route's
		// `end - start` cannot overflow (the slice is empty either way).
		let q = query("offset=1e19&limit=-1e300").unwrap();
		assert_eq!(
			(q.start, q.end),
			(9_007_199_254_740_991, -9_007_199_254_740_991)
		);
		assert!(q.end.checked_sub(q.start).is_some());

		// No minimum, as in TS: JS slice handles negatives.
		let q = query("limit=-5").unwrap();
		assert_eq!((q.start, q.end), (0, -5));
		// Fractions: slice(0.5, 2) is slice(0, 2).
		let q = query("limit=1.5&offset=0.5").unwrap();
		assert_eq!((q.start, q.end), (0, 2));
		let q = query("limit=0x10").unwrap();
		assert_eq!(q.end, 16);

		for (bad, path) in [
			("limit=201", "/"),
			("limit=abc", "/limit"),
			("limit=", "/limit"),
			("limit=inf", "/limit"),
			("limit=Infinity", "/"),
			("offset=Infinity", "/"),
			("offset=-Infinity", "/"),
			("isPinned=1", "/isPinned"),
			("filter=other", "/filter"),
		] {
			let error = query(bad).unwrap_err();
			assert_eq!(error.status.as_u16(), 422, "{bad}");
			assert_eq!(error.body.errors.as_ref().unwrap()[0].path, path, "{bad}");
		}
		// Elysia names the error source: a bound failure after `t.Numeric`
		// decodes is a "property" error, a bad value a "query" error.
		let why = |bad: &str| query(bad).unwrap_err().body.why.clone().unwrap_or_default();
		assert_eq!(
			why("limit=201"),
			"The property did not match the schema for this endpoint."
		);
		assert_eq!(
			why("limit=abc"),
			"The query did not match the schema for this endpoint."
		);
	}

	#[test]
	fn batch_body_rules() {
		let body: BatchThreadsBody = parse_json(br#"{"ids":["a"],"action":"pin"}"#).unwrap();
		assert!(body.validate().is_ok());
		assert_eq!(ThreadAction::from(body.action), ThreadAction::Pin);
		let empty: BatchThreadsBody = parse_json(br#"{"ids":[],"action":"read"}"#).unwrap();
		assert_eq!(empty.validate().unwrap_err().status.as_u16(), 422);
		let many = serde_json::json!({ "ids": vec!["t"; 101], "action": "read" });
		let many: BatchThreadsBody = parse_json(many.to_string().as_bytes()).unwrap();
		assert_eq!(many.validate().unwrap_err().status.as_u16(), 422);
		for action in ["close", "reopen", "delete"] {
			let body = format!(r#"{{"ids":["a"],"action":"{action}"}}"#);
			let error = parse_json::<BatchThreadsBody>(body.as_bytes()).unwrap_err();
			assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/action");
		}
	}

	#[test]
	fn update_body_rejects_null() {
		let body: UpdateThreadBody = parse_json(br#"{"status":"closed"}"#).unwrap();
		assert_eq!(body.status, Some(ThreadPatchStatus::Closed));
		assert!(parse_json::<UpdateThreadBody>(br#"{"isRead":null}"#).is_err());
		assert!(parse_json::<UpdateThreadBody>(br#"{"status":"spam"}"#).is_err());
	}

	#[test]
	fn inbound_email_comes_out_in_schema_order() {
		let email = ThreadEmailResponse::from(ThreadMessageEmail::Inbound(InboundEmail {
			id: "m".into(),
			from_email: "a@x.test".into(),
			from_name: None,
			to_emails: vec![],
			cc_emails: vec![],
			subject: None,
			text_body: None,
			html_body: None,
			created_at: "2026-01-01T00:00:00.000Z".into(),
			reply_to: None,
			is_read: true,
			is_starred: false,
			attachments: vec![],
		}));
		let json = serde_json::to_string(&email).unwrap();
		assert_eq!(
			json,
			r#"{"id":"m","fromEmail":"a@x.test","fromName":null,"toEmails":[],"ccEmails":[],"replyTo":null,"subject":null,"textBody":null,"htmlBody":null,"isRead":true,"isStarred":false,"attachments":[],"createdAt":"2026-01-01T00:00:00.000Z"}"#
		);
	}
}
