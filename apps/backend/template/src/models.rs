//! Database rows, request bodies and response bodies. Responses serialize
//! exactly like the drizzle rows the TS service returned: camelCase, columns
//! in schema order, timestamps as `Date.toISOString()`.

use chrono::{NaiveDateTime, SecondsFormat};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;

/// `Date.toISOString()` of a UTC `timestamp` column.
pub fn iso(at: NaiveDateTime) -> String {
	at.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A `template` row (the status enum read as text).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TemplateRow {
	pub id: String,
	pub name: String,
	pub slug: String,
	pub description: Option<String>,
	pub subject: Option<String>,
	pub from_email: Option<String>,
	pub reply_to: Option<String>,
	pub preview_text: Option<String>,
	pub organization_id: String,
	pub created_by_user_id: String,
	pub status: String,
	pub content: Value,
	pub variables: Option<Value>,
	pub current_version: Option<i32>,
	pub thumbnail_url: Option<String>,
	pub is_default: bool,
	pub deleted_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// A template, as every template endpoint returns it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateResponse {
	pub id: String,
	pub name: String,
	pub slug: String,
	pub description: Option<String>,
	pub subject: Option<String>,
	pub from_email: Option<String>,
	pub reply_to: Option<String>,
	pub preview_text: Option<String>,
	pub organization_id: String,
	pub created_by_user_id: String,
	#[schema(value_type = TemplateStatus)]
	pub status: String,
	#[schema(value_type = Vec<Object>)]
	pub content: Value,
	#[schema(value_type = Option<Vec<TemplateVariable>>)]
	pub variables: Option<Value>,
	pub current_version: Option<i32>,
	pub thumbnail_url: Option<String>,
	pub is_default: bool,
	pub deleted_at: Option<String>,
	pub created_at: String,
	pub updated_at: String,
}

impl From<TemplateRow> for TemplateResponse {
	fn from(row: TemplateRow) -> Self {
		Self {
			id: row.id,
			name: row.name,
			slug: row.slug,
			description: row.description,
			subject: row.subject,
			from_email: row.from_email,
			reply_to: row.reply_to,
			preview_text: row.preview_text,
			organization_id: row.organization_id,
			created_by_user_id: row.created_by_user_id,
			status: row.status,
			content: row.content,
			variables: row.variables,
			current_version: row.current_version,
			thumbnail_url: row.thumbnail_url,
			is_default: row.is_default,
			deleted_at: row.deleted_at.map(iso),
			created_at: iso(row.created_at),
			updated_at: iso(row.updated_at),
		}
	}
}

/// A `template_version` row, with its author when listed.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct VersionRow {
	pub id: String,
	pub template_id: String,
	pub version: i32,
	pub name: Option<String>,
	pub is_major: bool,
	pub subject: Option<String>,
	pub from_email: Option<String>,
	pub reply_to: Option<String>,
	pub preview_text: Option<String>,
	pub description: Option<String>,
	pub content: Value,
	pub variables: Option<Value>,
	pub rendered_html: Option<String>,
	pub created_by_user_id: String,
	pub created_at: NaiveDateTime,
}

/// The author of a version (`createdBy` relation).
#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct VersionAuthor {
	pub id: String,
	pub name: Option<String>,
	pub email: String,
	pub image: Option<String>,
}

/// A template version.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VersionResponse {
	pub id: String,
	pub template_id: String,
	pub version: i32,
	pub name: Option<String>,
	pub is_major: bool,
	pub subject: Option<String>,
	pub from_email: Option<String>,
	pub reply_to: Option<String>,
	pub preview_text: Option<String>,
	pub description: Option<String>,
	#[schema(value_type = Vec<Object>)]
	pub content: Value,
	#[schema(value_type = Option<Vec<TemplateVariable>>)]
	pub variables: Option<Value>,
	pub rendered_html: Option<String>,
	pub created_by_user_id: String,
	pub created_at: String,
	/// Only in `GET /v1/{id}/versions`.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub created_by: Option<VersionAuthor>,
}

impl VersionResponse {
	pub fn new(row: VersionRow, created_by: Option<VersionAuthor>) -> Self {
		Self {
			id: row.id,
			template_id: row.template_id,
			version: row.version,
			name: row.name,
			is_major: row.is_major,
			subject: row.subject,
			from_email: row.from_email,
			reply_to: row.reply_to,
			preview_text: row.preview_text,
			description: row.description,
			content: row.content,
			variables: row.variables,
			rendered_html: row.rendered_html,
			created_by_user_id: row.created_by_user_id,
			created_at: iso(row.created_at),
			created_by,
		}
	}
}

/// `POST /v1/{id}/versions`: the new version, and which draft or published
/// number it is.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatedVersionResponse {
	#[serde(flatten)]
	pub version: VersionResponse,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub draft_number: Option<i64>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub publish_number: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateListResponse {
	pub templates: Vec<TemplateResponse>,
	/// Templates on this page.
	pub total: usize,
	pub page: i64,
	pub limit: i64,
	/// Whether more results exist after this page.
	pub has_more: bool,
	/// Pass as `cursor` to fetch the next page. `null` on the last page.
	pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DeleteTemplateResponse {
	pub success: bool,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub id: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SuccessResponse {
	pub success: bool,
}

/// `draft | published | archived`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum TemplateStatus {
	Draft,
	Published,
	Archived,
}

impl TemplateStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Draft => "draft",
			Self::Published => "published",
			Self::Archived => "archived",
		}
	}
}

/// `string | number`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum VariableType {
	String,
	Number,
}

/// A template variable.
#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateVariable {
	pub name: String,
	#[serde(rename = "type")]
	pub kind: VariableType,
	pub default_value: Option<String>,
}

impl TemplateVariable {
	pub fn to_value(&self) -> Value {
		serde_json::to_value(self).unwrap_or(Value::Null)
	}
}

/// `POST /v1/create`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateTemplateBody {
	/// 1–255 characters.
	pub name: String,
	/// Org-unique handle for sending by slug, e.g. welcome-email. Generated from the name when omitted.
	#[schema(pattern = "^[a-z0-9]+(?:-[a-z0-9]+)*$", max_length = 128)]
	pub slug: Option<String>,
	pub description: Option<String>,
	#[schema(max_length = 500)]
	pub subject: Option<String>,
	#[schema(max_length = 255)]
	pub from_email: Option<String>,
	#[schema(max_length = 255)]
	pub reply_to: Option<String>,
	/// Editor blocks; `{{{variable}}}` placeholders in them become the template's variables.
	#[schema(value_type = Option<Vec<Object>>)]
	pub content: Option<Vec<Value>>,
}

/// `PUT /v1/{id}`. Omitted fields are left as they are.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTemplateBody {
	pub name: Option<String>,
	/// Org-unique handle for sending by slug. Changing it breaks API calls that use the old slug.
	#[schema(pattern = "^[a-z0-9]+(?:-[a-z0-9]+)*$", max_length = 128)]
	pub slug: Option<String>,
	pub description: Option<String>,
	#[schema(max_length = 500)]
	pub subject: Option<String>,
	#[schema(max_length = 255)]
	pub from_email: Option<String>,
	#[schema(max_length = 255)]
	pub reply_to: Option<String>,
	pub preview_text: Option<String>,
	#[schema(value_type = Option<Vec<Object>>)]
	pub content: Option<Vec<Value>>,
	/// Composed HTML of the draft content. Refreshes the list thumbnail until the template is first published; not stored.
	pub rendered_html: Option<String>,
	pub variables: Option<Vec<TemplateVariable>>,
	pub status: Option<TemplateStatus>,
}

/// `POST /v1/{id}/versions`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateVersionBody {
	#[schema(value_type = Vec<Object>)]
	pub content: Vec<Value>,
	#[schema(max_length = 500)]
	pub subject: Option<String>,
	#[schema(max_length = 255)]
	pub from_email: Option<String>,
	#[schema(max_length = 255)]
	pub reply_to: Option<String>,
	pub preview_text: Option<String>,
	#[schema(max_length = 500)]
	pub description: Option<String>,
	#[schema(max_length = 255)]
	pub name: Option<String>,
	/// A published version (`true`) or a draft.
	pub is_major: Option<bool>,
	pub rendered_html: Option<String>,
	pub variables: Option<Vec<TemplateVariable>>,
}

/// `POST /v1/{id}/test`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestTemplateBody {
	#[schema(min_length = 1)]
	pub to: String,
	pub from_email: Option<String>,
	pub subject: Option<String>,
	pub html: Option<String>,
	#[schema(value_type = Option<Object>)]
	pub variables: Option<Map<String, Value>>,
}
