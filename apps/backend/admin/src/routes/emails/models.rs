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
	/// Comma-separated organization IDs whose emails are left out (at most
	/// 20); the console shows a high-volume sender in its own tab.
	pub exclude_organization_id: Option<String>,
	pub user_id: Option<String>,
	/// ISO 8601 instant: only emails created at or after it. At most 90 days
	/// ago.
	pub since: Option<String>,
	/// ISO 8601 instant: only emails created before it. After `since`, and
	/// at most 90 days after it.
	pub until: Option<String>,
	/// `false` skips counting the matches (`total` is then null); for
	/// callers that only show the newest rows. Default `true`.
	pub count: Option<bool>,
}

/// The validated filters of the list (and its count).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EmailListFilter {
	pub organization_id: Option<String>,
	/// `organization_id <> ALL(..)`; empty means no exclusion.
	pub exclude_organization_ids: Vec<String>,
	pub user_id: Option<String>,
	pub status: Option<String>,
	/// `%q%`, escaped for `ILIKE .. ESCAPE '\'`.
	pub pattern: Option<String>,
	/// `created_at >= since` (UTC).
	pub since: Option<NaiveDateTime>,
	/// `created_at < until` (UTC).
	pub until: Option<NaiveDateTime>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailItem {
	pub id: String,
	pub organization_id: String,
	/// Null when the organization no longer exists.
	pub organization_name: Option<String>,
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
	/// Emails matching the filters; null when the request passed
	/// `count=false`.
	pub total: Option<i64>,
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

/// What `GET /v1/emails/by-organization` sorts by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ByOrganizationSort {
	#[default]
	Sent,
	Delivered,
	Bounced,
	Failed,
	BounceRate,
	LastSentAt,
}

impl ByOrganizationSort {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Sent => "sent",
			Self::Delivered => "delivered",
			Self::Bounced => "bounced",
			Self::Failed => "failed",
			Self::BounceRate => "bounceRate",
			Self::LastSentAt => "lastSentAt",
		}
	}
}

/// Sort direction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SortOrder {
	#[default]
	Desc,
	Asc,
}

impl SortOrder {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Desc => "desc",
			Self::Asc => "asc",
		}
	}
}

/// Query of `GET /v1/emails/by-organization`.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ByOrganizationQuery {
	/// Required. ISO 8601 instant: count emails created at or after it
	/// (rounded down to the minute). At most 90 days ago.
	#[param(required = true)]
	pub since: Option<String>,
	/// ISO 8601 instant: count emails created before it. Default now; after
	/// `since` and at most 31 days after it.
	pub until: Option<String>,
	/// Matches the organization's name, id or slug (case-insensitive).
	pub q: Option<String>,
	/// `sent` (default), `delivered`, `bounced`, `failed`, `bounceRate` or
	/// `lastSentAt`.
	#[param(inline)]
	pub sort: Option<ByOrganizationSort>,
	/// `desc` (default) or `asc`.
	#[param(inline)]
	pub order: Option<SortOrder>,
	/// 1 to 200, default 50.
	pub limit: Option<i64>,
	/// 0 to 10,000, default 0.
	pub offset: Option<i64>,
}

/// The validated parameters of the by-organization rollup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByOrganizationParams {
	/// Rounded down to the minute.
	pub since: NaiveDateTime,
	pub until: NaiveDateTime,
	/// `%q%`, escaped for `ILIKE .. ESCAPE '\'`.
	pub pattern: Option<String>,
	pub sort: ByOrganizationSort,
	pub order: SortOrder,
	pub limit: i64,
	pub offset: i64,
}

/// A sending domain's share of an organization's email in the window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct DomainSent {
	pub domain: String,
	pub sent: i64,
}

/// One organization's email in the window. Every count is of `email_log`
/// rows created in the window, by their current status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationEmailRow {
	pub organization_id: String,
	pub name: String,
	pub slug: String,
	/// `organization_plan.plan_id`, or `free` without a plan row.
	pub plan: String,
	/// `active` or `suspended`.
	pub status: String,
	/// Restricted from sending (phishing or scam review).
	pub restricted: bool,
	pub is_suspect: bool,
	/// Abuse events still `open` that were raised in the window.
	pub open_abuse_events: i64,
	/// Emails created in the window, whatever their status. The status
	/// counts below add up to it, except `archived` emails (none today),
	/// which count only here.
	pub sent: i64,
	/// Status `delivered` (accepted by the receiving server). Spam
	/// complaints are counted in `complained`, not here.
	pub delivered: i64,
	/// Status `pending` or `sent` (accepted, no final outcome yet).
	pub pending: i64,
	pub bounced: i64,
	pub failed: i64,
	/// Status `spam` (a spam complaint).
	pub complained: i64,
	/// `delivered / sent` (0 to 1); excludes `complained`, and emails still
	/// `pending` lower it until they get an outcome.
	pub delivery_rate: f64,
	/// `bounced / sent` (0 to 1).
	pub bounce_rate: f64,
	/// `failed / sent` (0 to 1).
	pub failure_rate: f64,
	/// When the newest email in the window was created.
	#[schema(format = DateTime)]
	pub last_sent_at: String,
	/// Up to three sending domains, most email first.
	pub top_domains: Vec<DomainSent>,
}

/// The window's counts across every organization (not narrowed by `q`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ByOrganizationTotals {
	pub sent: i64,
	pub delivered: i64,
	pub pending: i64,
	pub bounced: i64,
	pub failed: i64,
	pub complained: i64,
	/// Organizations that sent at least one email in the window.
	pub organizations: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ByOrganizationResponse {
	pub items: Vec<OrganizationEmailRow>,
	/// Organizations that sent in the window and match `q`.
	pub total: i64,
	/// The largest `sent` among the organizations matching `q` (on any page),
	/// for drawing each row's share of the busiest sender.
	pub max_sent: i64,
	pub totals: ByOrganizationTotals,
	/// When this response was computed (it may be served from the cache for
	/// up to 30 seconds).
	#[schema(format = DateTime)]
	pub generated_at: String,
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

/// An organization with its own tab on the console's Emails page.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailTab {
	pub organization_id: String,
	pub organization_name: String,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

/// `GET /v1/emails/tabs`, and the list after adding or removing one.
#[derive(Debug, Serialize, ToSchema)]
pub struct EmailTabsResponse {
	pub items: Vec<EmailTab>,
}
