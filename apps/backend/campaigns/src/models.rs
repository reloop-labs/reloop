//! Database rows, request bodies and response bodies. Response field names
//! and order match the TS mappers (`campaign.mappers.ts`) byte for byte;
//! optional fields are omitted, never `null`, as in the TS responses.

use chrono::{NaiveDateTime, SecondsFormat};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

/// `Date.toISOString()` of a UTC `timestamp` column.
pub fn iso(at: NaiveDateTime) -> String {
	at.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub const RECIPIENT_STATUSES: [&str; 5] = ["pending", "sending", "sent", "skipped", "failed"];
pub const RECIPIENT_CATEGORIES: [&str; 6] = [
	"unsubscribed",
	"bounced",
	"suppressed",
	"complained",
	"clicked",
	"all",
];

/// A `campaign` row. Enum columns are read as text (see
/// [`crate::db::CAMPAIGN_COLUMNS`]). Every column is read so the row is
/// complete for any caller, though the HTTP surface ignores a few.
#[derive(Debug, Clone, sqlx::FromRow)]
#[allow(dead_code)]
pub struct CampaignRow {
	pub id: String,
	pub organization_id: String,
	pub user_id: String,
	pub name: String,
	pub subject: String,
	pub preview_text: Option<String>,
	pub from_name: String,
	pub from_email: String,
	pub reply_to: Option<String>,
	pub status: String,
	pub audience_type: String,
	pub audience_target_id: Option<String>,
	pub audience_target_name: Option<String>,
	/// jsonb `string[]`.
	pub csv_emails: Value,
	pub template_id: Option<String>,
	/// jsonb TipTap document (an array).
	pub content: Value,
	pub content_html: String,
	pub scheduled_at: Option<NaiveDateTime>,
	pub started_at: Option<NaiveDateTime>,
	pub sent_at: Option<NaiveDateTime>,
	pub cancelled_at: Option<NaiveDateTime>,
	pub recipient_count: i32,
	pub sent_count: i32,
	pub delivered_count: i32,
	pub opened_count: i32,
	pub clicked_count: i32,
	pub failed_count: i32,
	pub skipped_count: i32,
	pub last_error: Option<String>,
	pub deleted_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// A campaign, as every campaign endpoint returns it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CampaignResponse {
	pub id: String,
	pub organization_id: String,
	pub name: String,
	pub subject: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub preview_text: Option<String>,
	pub from_name: String,
	pub from_email: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub reply_to: Option<String>,
	#[schema(value_type = CampaignStatusDoc)]
	pub status: String,
	#[schema(value_type = AudienceTypeDoc)]
	pub audience_type: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub audience_target_id: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub audience_target_name: Option<String>,
	pub recipient_count: i64,
	pub sent_count: i64,
	pub delivered_count: i64,
	pub opened_count: i64,
	pub clicked_count: i64,
	pub failed_count: i64,
	pub skipped_count: i64,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub template_id: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub template_name: Option<String>,
	#[schema(value_type = Vec<Object>)]
	pub content: Value,
	pub content_html: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub scheduled_at: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub sent_at: Option<String>,
	pub created_at: String,
	pub updated_at: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub last_error: Option<String>,
}

impl CampaignResponse {
	/// `toCampaignResponse(row, templateName)`.
	pub fn new(row: &CampaignRow, template_name: Option<String>) -> Self {
		Self {
			id: row.id.clone(),
			organization_id: row.organization_id.clone(),
			name: row.name.clone(),
			subject: row.subject.clone(),
			preview_text: row.preview_text.clone(),
			from_name: row.from_name.clone(),
			from_email: row.from_email.clone(),
			reply_to: row.reply_to.clone(),
			status: row.status.clone(),
			audience_type: row.audience_type.clone(),
			audience_target_id: row.audience_target_id.clone(),
			audience_target_name: row.audience_target_name.clone(),
			recipient_count: row.recipient_count.into(),
			sent_count: row.sent_count.into(),
			delivered_count: row.delivered_count.into(),
			opened_count: row.opened_count.into(),
			clicked_count: row.clicked_count.into(),
			failed_count: row.failed_count.into(),
			skipped_count: row.skipped_count.into(),
			template_id: row.template_id.clone(),
			template_name,
			content: if row.content.is_array() {
				row.content.clone()
			} else {
				Value::Array(Vec::new())
			},
			content_html: row.content_html.clone(),
			scheduled_at: row.scheduled_at.map(iso),
			sent_at: row.sent_at.map(iso),
			created_at: iso(row.created_at),
			updated_at: iso(row.updated_at),
			last_error: row.last_error.clone(),
		}
	}
}

/// `draft | scheduled | sending | sent | cancelled` (documentation only).
#[derive(ToSchema)]
#[schema(as = CampaignStatus)]
#[allow(dead_code)]
#[serde(rename_all = "lowercase")]
pub enum CampaignStatusDoc {
	Draft,
	Scheduled,
	Sending,
	Sent,
	Cancelled,
}

/// `all | group | channel | csv` (documentation only).
#[derive(ToSchema)]
#[schema(as = AudienceType)]
#[allow(dead_code)]
#[serde(rename_all = "lowercase")]
pub enum AudienceTypeDoc {
	All,
	Group,
	Channel,
	Csv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AudienceType {
	All,
	Group,
	Channel,
	Csv,
}

impl AudienceType {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::All => "all",
			Self::Group => "group",
			Self::Channel => "channel",
			Self::Csv => "csv",
		}
	}
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CampaignListResponse {
	pub campaigns: Vec<CampaignResponse>,
	pub total: i64,
	pub page: i64,
	pub limit: i64,
	/// Whether more results exist after this page.
	pub has_more: bool,
	/// Pass as `cursor` to fetch the next page. `null` on the last page.
	pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DeleteCampaignResponse {
	pub success: bool,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub id: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SuccessResponse {
	pub success: bool,
}

/// `campaign_recipient` joined with its contact and email log, plus click
/// counts, for `GET /v1/{id}/recipients`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RecipientListRow {
	pub id: String,
	pub email: String,
	pub contact_id: Option<String>,
	pub status: String,
	pub skip_reason: Option<String>,
	pub email_log_id: Option<String>,
	pub error: Option<String>,
	pub opened_at: Option<NaiveDateTime>,
	pub clicked_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
	pub contact_first_name: Option<String>,
	pub contact_last_name: Option<String>,
	pub contact_status: Option<String>,
	pub contact_suppression_reason: Option<String>,
	pub email_log_status: Option<String>,
	pub click_count: i32,
	pub unique_click_count: i32,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecipientResponse {
	pub id: String,
	pub email: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub contact_id: Option<String>,
	#[schema(value_type = RecipientStatusDoc)]
	pub status: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub skip_reason: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub email_log_id: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub error: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub category: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub contact_name: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub opened_at: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub clicked_at: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub click_count: Option<i64>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub unique_click_count: Option<i64>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub updated_at: Option<String>,
}

/// `pending | sending | sent | skipped | failed` (documentation only).
#[derive(ToSchema)]
#[schema(as = RecipientStatus)]
#[allow(dead_code)]
#[serde(rename_all = "lowercase")]
pub enum RecipientStatusDoc {
	Pending,
	Sending,
	Sent,
	Skipped,
	Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ClickedLink {
	pub url: String,
	pub click_count: i64,
	pub unique_click_count: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct RecipientCounts {
	pub unsubscribed: i64,
	pub bounced: i64,
	pub suppressed: i64,
	pub complained: i64,
	pub clicked: i64,
	pub clicked_total: i64,
	pub all: i64,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecipientListResponse {
	pub recipients: Vec<RecipientResponse>,
	pub links: Vec<ClickedLink>,
	pub total: i64,
	pub page: i64,
	pub limit: i64,
	pub has_more: bool,
	pub next_cursor: Option<String>,
	pub counts: RecipientCounts,
}

/// Optional fields that may be omitted but not sent as `null` (TypeBox
/// `t.Optional(t.String())` refuses `null`); serde would otherwise read
/// `null` as "omitted".
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
	deserializer: D,
) -> Result<Option<T>, D::Error> {
	T::deserialize(deserializer).map(Some)
}

/// `POST /v1/create` body. Lengths are checked in `validate.rs`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateCampaignBody {
	#[schema(min_length = 1, max_length = 255)]
	pub name: String,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub subject: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 1000, nullable = false)]
	pub preview_text: Option<String>,
	/// May be empty on drafts; required to send or schedule.
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub from_name: Option<String>,
	/// May be empty on drafts; required to send or schedule.
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub from_email: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub reply_to: Option<String>,
	pub audience_type: AudienceType,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub audience_target_id: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub audience_target_name: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub template_id: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<Vec<Object>>, nullable = false)]
	pub content: Option<Vec<Value>>,
	#[serde(default, deserialize_with = "present")]
	#[schema(nullable = false)]
	pub content_html: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_items = 50000, nullable = false)]
	pub csv_emails: Option<Vec<String>>,
	/// ISO 8601 time in the future; schedules the campaign.
	#[serde(default, deserialize_with = "present")]
	#[schema(nullable = false)]
	pub scheduled_at: Option<String>,
	/// Start sending right away (takes precedence over scheduledAt).
	#[serde(default, deserialize_with = "present")]
	#[schema(nullable = false)]
	pub send_immediately: Option<bool>,
}

/// `PATCH /v1/{id}` body. Every field is optional.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCampaignBody {
	#[serde(default, deserialize_with = "present")]
	#[schema(min_length = 1, max_length = 255, nullable = false)]
	pub name: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub subject: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 1000, nullable = false)]
	pub preview_text: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub from_name: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub from_email: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub reply_to: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(nullable = false)]
	pub audience_type: Option<AudienceType>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub audience_target_id: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub audience_target_name: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_length = 255, nullable = false)]
	pub template_id: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<Vec<Object>>, nullable = false)]
	pub content: Option<Vec<Value>>,
	#[serde(default, deserialize_with = "present")]
	#[schema(nullable = false)]
	pub content_html: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(max_items = 50000, nullable = false)]
	pub csv_emails: Option<Vec<String>>,
}

/// `POST /v1/{id}/schedule` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleBody {
	/// ISO 8601 date-time in the future.
	#[schema(format = DateTime)]
	pub scheduled_at: String,
}

/// `POST /v1/{id}/test` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct TestSendBody {
	/// Recipient of the test email.
	#[schema(max_length = 320)]
	pub to: String,
	/// Merge variables, overriding the defaults (`firstName` = "there", ...).
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<Object>, nullable = false)]
	pub variables: Option<serde_json::Map<String, Value>>,
}

/// `GET /v1/list` query (documentation only; parsed by `validate`).
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub struct ListCampaignsQueryDoc {
	/// Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination.
	#[param(max_length = 512)]
	cursor: Option<String>,
	/// Page number, from 1.
	page: Option<i64>,
	/// Results per page (default 10, at most 100).
	limit: Option<i64>,
	/// Case-insensitive match on name, subject or audience name.
	#[param(max_length = 255)]
	search: Option<String>,
	/// One status or several comma-separated, e.g. "draft,scheduled".
	#[param(
		pattern = "^(draft|scheduled|sending|sent|cancelled)(,(draft|scheduled|sending|sent|cancelled))*$"
	)]
	status: Option<String>,
}

/// `GET /v1/{id}/recipients` query (documentation only).
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub struct ListRecipientsQueryDoc {
	/// Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination.
	#[param(max_length = 512)]
	cursor: Option<String>,
	/// Page number, from 1.
	page: Option<i64>,
	/// Results per page (default 50, at most 100).
	limit: Option<i64>,
	/// `pending`, `sending`, `sent`, `skipped` or `failed`.
	status: Option<String>,
	/// `unsubscribed`, `bounced`, `suppressed`, `complained`, `clicked` or `all`.
	category: Option<String>,
	/// Case-insensitive match on email or contact name (and link URL).
	#[param(max_length = 255)]
	search: Option<String>,
}
