//! Database rows and response bodies.
//!
//! Field names, their order (the TypeBox schema's, which Elysia's response
//! normalization rebuilt every body in), and null versus omitted are part of
//! the public API; keep them stable. (Response structs use `//` comments: a
//! doc comment becomes a public OpenAPI description.)

use chrono::{DateTime, NaiveDateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use utoipa::{
	ToSchema,
	openapi::{
		Object, ObjectBuilder, Type,
		extensions::Extensions,
		schema::{AnyOfBuilder, SchemaType},
	},
};

use crate::{
	contact_history::ContactHistoryChange,
	engagement_score::{Engagement, EngagementInputs},
	js::js_numbers,
	send_origin::EmailSendOrigin,
};

/// A string constant (`t.Literal`) in the OpenAPI document.
fn literal(value: &'static str) -> ObjectBuilder {
	ObjectBuilder::new()
		.schema_type(Type::String)
		.extensions(Some(Extensions::from_iter([("const", value)])))
}

/// Any JSON value (TypeBox `t.Any()`): `{}` in the OpenAPI document.
pub fn any_json() -> Object {
	Object::with_type(SchemaType::AnyValue)
}

/// [`any_json`] with a description (a doc comment is not applied to a
/// `schema_with` field).
fn described_json(description: &str) -> Object {
	ObjectBuilder::new()
		.schema_type(SchemaType::AnyValue)
		.description(Some(description))
		.build()
}

fn metadata_json() -> Object {
	described_json("Additional structured metadata")
}

fn request_body_json() -> Object {
	described_json("The request body sent by the user")
}

fn enriched_email_json() -> Object {
	described_json(
		"Enriched email log details. Only present when the log metadata contains an email ID.",
	)
}

/// Any JSON value or null: `anyOf: [{}, {type: null}]`.
fn any_json_or_null() -> AnyOfBuilder {
	AnyOfBuilder::new()
		.item(any_json())
		.item(Object::with_type(Type::Null))
}

/// `t.Union([t.String(), t.Number(), t.Null()])`.
pub fn string_number_or_null() -> AnyOfBuilder {
	AnyOfBuilder::new()
		.item(Object::with_type(Type::String))
		.item(Object::with_type(Type::Number))
		.item(Object::with_type(Type::Null))
}

/// A string from a fixed list (TypeBox `t.Union` of literals): `enum`.
pub fn string_enum(values: &[&str]) -> Object {
	ObjectBuilder::new()
		.schema_type(Type::String)
		.enum_values(Some(values.iter().copied()))
		.build()
}

fn list_literal() -> ObjectBuilder {
	literal("list")
}
fn engagement_literal() -> ObjectBuilder {
	literal("engagement")
}
fn contact_activity_literal() -> ObjectBuilder {
	literal("contact_activity")
}
fn contact_history_literal() -> ObjectBuilder {
	literal("contact_history")
}

// ─── Rows ──────────────────────────────────────────────────────────────

/// An `activity_log` row (the columns this service reads).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ActivityLogRow {
	pub id: String,
	pub event: String,
	pub level: String,
	pub trace_id: Option<String>,
	pub metadata: Value,
	pub request_details: Value,
	pub request_body: Value,
	pub status_code: Option<i32>,
	pub created_at: DateTime<Utc>,
	pub actor_type: String,
	pub actor_id: Option<String>,
	pub resource_type: String,
	pub resource_id: Option<String>,
	pub service: String,
	pub action: String,
	pub ip_address: Option<String>,
	pub user_agent: Option<String>,
	pub environment: String,
}

/// An `email_log` row for a list page, with its event types.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EmailLogListRow {
	pub id: String,
	pub subject: String,
	pub from_email: String,
	pub to_emails: Value,
	pub status: String,
	pub created_at: NaiveDateTime,
	pub attachments: Value,
	pub source: String,
	pub tags: Value,
	pub event_types: Vec<String>,
}

/// What a live update needs.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LiveEmailLogRow {
	pub id: String,
	pub organization_id: String,
	pub subject: String,
	pub from_email: String,
	pub to_emails: Value,
	pub status: String,
	pub created_at: NaiveDateTime,
	pub attachments: Value,
	pub source: String,
	pub event_types: Vec<String>,
}

/// A whole `email_log` row.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EmailLogRow {
	pub id: String,
	pub message_id: String,
	pub rfc_message_id: Option<String>,
	pub organization_id: String,
	pub domain_id: String,
	pub user_id: Option<String>,
	pub apikey_id: Option<String>,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Value,
	pub cc_emails: Option<Value>,
	pub bcc_emails: Option<Value>,
	pub reply_to: Option<String>,
	pub subject: String,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub raw_message: Option<String>,
	pub attachments: Value,
	pub idempotency_key: Option<String>,
	pub status: String,
	pub priority: String,
	pub source: String,
	pub tags: Value,
	pub error_message: Option<String>,
	pub provider: String,
	pub provider_message_id: Option<String>,
	pub size: i64,
	pub headers: Option<Value>,
	pub sent_at: Option<NaiveDateTime>,
	pub delivered_at: Option<NaiveDateTime>,
	pub failed_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// An `email_event` row with the open/click request capture.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EmailEventRow {
	pub id: String,
	#[sqlx(rename = "type")]
	pub kind: String,
	pub metadata: Option<Value>,
	pub request_headers: Option<Value>,
	pub client_ip: Option<String>,
	pub created_at: NaiveDateTime,
}

/// An `email_event` row without the request capture.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EmailEventBrief {
	pub email_log_id: String,
	pub id: String,
	#[sqlx(rename = "type")]
	pub kind: String,
	pub metadata: Option<Value>,
	pub created_at: NaiveDateTime,
}

/// An `email_log` row for the contact activity timeline.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ContactEmailRow {
	pub id: String,
	pub subject: String,
	pub from_email: String,
	pub to_emails: Value,
	pub status: String,
	pub sent_at: Option<NaiveDateTime>,
	pub delivered_at: Option<NaiveDateTime>,
	pub failed_at: Option<NaiveDateTime>,
	pub error_message: Option<String>,
	pub created_at: NaiveDateTime,
}

/// One `GET /v1/emails/stats` bucket.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EmailStatsRow {
	pub date: String,
	pub sent: i64,
	pub delivered: i64,
	pub bounced: i64,
	pub spam: i64,
	pub permanent: i64,
	pub transient: i64,
	pub undetermined: i64,
	pub opened: i64,
}

// ─── Logs ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct LogEntry {
	/// Unique log identifier
	pub uuid: String,
	/// Event or log name
	pub event: String,
	/// Stored log level
	pub level: String,
	#[schema(required = true)]
	pub trace_id: Option<String>,
	#[schema(schema_with = any_json)]
	pub metadata: Value,
	/// HTTP status code
	#[schema(required = true)]
	pub status_code: Option<i32>,
	#[schema(format = DateTime)]
	pub created_at: String,
	#[serde(rename = "requestDetails")]
	#[schema(schema_with = any_json)]
	pub request_details: Value,
	#[schema(schema_with = request_body_json)]
	pub request_body: Value,
	pub actor_type: Option<String>,
	pub actor_id: Option<String>,
	pub resource_type: Option<String>,
	pub resource_id: Option<String>,
	pub service: Option<String>,
	pub action: Option<String>,
	pub ip_address: Option<String>,
	pub user_agent: Option<String>,
	pub environment: Option<String>,
}

/// `row.field || null`: empty strings read as null.
fn or_null(value: &str) -> Option<String> {
	(!value.is_empty()).then(|| value.to_string())
}

fn opt_or_null(value: &Option<String>) -> Option<String> {
	value.as_deref().and_then(or_null)
}

impl LogEntry {
	pub fn new(row: ActivityLogRow) -> Self {
		Self {
			actor_type: or_null(&row.actor_type),
			actor_id: opt_or_null(&row.actor_id),
			resource_type: or_null(&row.resource_type),
			resource_id: opt_or_null(&row.resource_id),
			service: or_null(&row.service),
			action: or_null(&row.action),
			ip_address: opt_or_null(&row.ip_address),
			user_agent: opt_or_null(&row.user_agent),
			environment: or_null(&row.environment),
			uuid: row.id,
			event: row.event,
			level: row.level,
			trace_id: row.trace_id,
			metadata: crate::js::or_empty_object(row.metadata),
			status_code: row.status_code,
			created_at: crate::js::iso_utc(row.created_at),
			request_details: crate::js::or_empty_object(row.request_details),
			request_body: crate::js::or_empty_object(row.request_body),
		}
	}
}

#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct LevelStats {
	pub debug: i64,
	pub info: i64,
	pub warn: i64,
	pub error: i64,
	pub fatal: i64,
}

impl LevelStats {
	/// The per-level counts of `(level, rows)` and their total. Levels
	/// outside the five still count toward the total, as in TS.
	pub fn from_counts(levels: Vec<(String, i64)>) -> (Self, i64) {
		let mut stats = Self::default();
		let mut total = 0;
		for (level, rows) in levels {
			total += rows;
			match level.as_str() {
				"debug" => stats.debug = rows,
				"info" => stats.info = rows,
				"warn" => stats.warn = rows,
				"error" => stats.error = rows,
				"fatal" => stats.fatal = rows,
				_ => {}
			}
		}
		(stats, total)
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListLogsResponse {
	pub logs: Vec<LogEntry>,
	pub count: i64,
	/// Whether more results exist after this page.
	pub has_more: bool,
	/// Pass as `cursor` to fetch the next page. `null` on the last page.
	#[schema(required = true)]
	pub next_cursor: Option<String>,
	#[schema(nullable = false)]
	pub stats: Option<LevelStats>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct LogDetail {
	/// Unique event identifier
	pub uuid: String,
	/// Event name
	pub event: String,
	/// Stored log level
	pub level: String,
	/// Distributed trace identifier
	#[schema(required = true)]
	pub trace_id: Option<String>,
	#[schema(schema_with = metadata_json)]
	pub metadata: Value,
	/// HTTP status code
	#[schema(required = true)]
	pub status_code: Option<i32>,
	#[schema(format = DateTime)]
	pub created_at: String,
	#[serde(rename = "requestDetails")]
	#[schema(schema_with = any_json)]
	pub request_details: Value,
	#[schema(schema_with = request_body_json)]
	pub request_body: Value,
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(schema_with = enriched_email_json, required = false)]
	pub email: Option<EmailLogRawEntry>,
	pub actor_type: Option<String>,
	pub actor_id: Option<String>,
	pub resource_type: Option<String>,
	pub resource_id: Option<String>,
	pub service: Option<String>,
	pub action: Option<String>,
	pub ip_address: Option<String>,
	pub user_agent: Option<String>,
	pub environment: Option<String>,
}

impl LogDetail {
	pub fn new(row: ActivityLogRow, email: Option<EmailLogRawEntry>) -> Self {
		let entry = LogEntry::new(row);
		Self {
			uuid: entry.uuid,
			event: entry.event,
			level: entry.level,
			trace_id: entry.trace_id,
			metadata: entry.metadata,
			// `row.statusCode || null`: 0 reads as null here (not in the list).
			status_code: entry.status_code.filter(|code| *code != 0),
			created_at: entry.created_at,
			request_details: entry.request_details,
			request_body: entry.request_body,
			email,
			actor_type: entry.actor_type,
			actor_id: entry.actor_id,
			resource_type: entry.resource_type,
			resource_id: entry.resource_id,
			service: entry.service,
			action: entry.action,
			ip_address: entry.ip_address,
			user_agent: entry.user_agent,
			environment: entry.environment,
		}
	}
}

// ─── Email logs ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailLogEntry {
	pub id: String,
	pub subject: String,
	pub from_email: String,
	#[schema(value_type = Vec<String>)]
	pub to_emails: Value,
	pub status: String,
	pub created_at: String,
	#[schema(nullable = false)]
	pub has_attachments: Option<bool>,
	#[schema(nullable = false)]
	pub source: Option<String>,
	pub origin: Option<EmailSendOrigin>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListEmailLogsResponse {
	#[schema(schema_with = list_literal)]
	pub object: &'static str,
	pub data: Vec<EmailLogEntry>,
	pub total: i64,
	pub page: i64,
	pub limit: i64,
	/// Whether more results exist after this page.
	pub has_more: bool,
	/// Pass as `cursor` to fetch the next page. `null` on the last page.
	#[schema(required = true)]
	pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailLogAttachment {
	pub id: String,
	pub filename: String,
	pub content_type: String,
	#[serde(serialize_with = "crate::js::js_number")]
	pub size: f64,
	pub storage_path: String,
	#[serde(skip_serializing_if = "Absent::is_absent")]
	#[schema(value_type = Option<String>)]
	pub content_disposition: Absent<Value>,
	#[serde(skip_serializing_if = "Absent::is_absent")]
	#[schema(value_type = Option<String>)]
	pub content_id: Absent<Value>,
}

/// A field that is either omitted or present (possibly as `null`).
#[derive(Debug, Clone, PartialEq)]
pub enum Absent<T> {
	Absent,
	Present(T),
}

impl<T> Absent<T> {
	pub fn is_absent(&self) -> bool {
		matches!(self, Self::Absent)
	}
}

impl<T: Serialize> Serialize for Absent<T> {
	fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		match self {
			Self::Absent => serializer.serialize_none(),
			Self::Present(value) => value.serialize(serializer),
		}
	}
}

impl EmailLogAttachment {
	/// The documented fields of one stored attachment (the response schema
	/// dropped any others); missing required fields read as empty.
	pub fn project(value: &Value) -> Self {
		let text = |key: &str| {
			value
				.get(key)
				.and_then(Value::as_str)
				.unwrap_or_default()
				.to_string()
		};
		let optional = |key: &str| match value.get(key) {
			Some(found) => Absent::Present(found.clone()),
			None => Absent::Absent,
		};
		Self {
			id: text("id"),
			filename: text("filename"),
			content_type: text("contentType"),
			size: value
				.get("size")
				.and_then(Value::as_f64)
				.unwrap_or_default(),
			storage_path: text("storagePath"),
			content_disposition: optional("contentDisposition"),
			content_id: optional("contentId"),
		}
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailEventLine {
	pub id: String,
	#[serde(rename = "type")]
	pub kind: String,
	#[schema(schema_with = any_json_or_null, required = true)]
	pub metadata: Option<Value>,
	/// Raw headers of the open-pixel or click request (credentials removed)
	#[schema(value_type = Option<Object>)]
	pub request_headers: Option<Value>,
	/// Address the open or click request came from
	pub client_ip: Option<String>,
	pub created_at: String,
}

impl EmailEventLine {
	pub fn new(event: EmailEventRow) -> Self {
		Self {
			id: event.id,
			kind: event.kind,
			metadata: event.metadata.filter(|m| !m.is_null()),
			request_headers: event.request_headers.filter(|h| !h.is_null()),
			client_ip: event.client_ip,
			created_at: crate::js::iso(event.created_at),
		}
	}
}

/// `GET /v1/emails/{id}`: the documented fields only.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailLogFullEntry {
	pub id: String,
	pub message_id: String,
	pub organization_id: String,
	pub domain_id: String,
	pub from_email: String,
	#[schema(required = true)]
	pub from_name: Option<String>,
	#[schema(value_type = Vec<String>)]
	pub to_emails: Value,
	#[schema(value_type = Option<Vec<String>>, required = true)]
	pub cc_emails: Option<Value>,
	#[schema(value_type = Option<Vec<String>>, required = true)]
	pub bcc_emails: Option<Value>,
	#[schema(required = true)]
	pub reply_to: Option<String>,
	pub subject: String,
	#[schema(required = true)]
	pub text_body: Option<String>,
	#[schema(required = true)]
	pub html_body: Option<String>,
	pub raw_message: Option<String>,
	pub status: String,
	#[schema(required = true)]
	pub error_message: Option<String>,
	pub provider: String,
	pub size: i64,
	#[schema(value_type = Option<Object>, required = true)]
	pub headers: Option<Value>,
	#[schema(required = true)]
	pub sent_at: Option<String>,
	#[schema(required = true)]
	pub delivered_at: Option<String>,
	#[schema(required = true)]
	pub failed_at: Option<String>,
	pub created_at: String,
	pub updated_at: String,
	#[schema(nullable = false)]
	pub attachments: Option<Vec<EmailLogAttachment>>,
	#[schema(nullable = false)]
	pub events: Option<Vec<EmailEventLine>>,
	#[schema(nullable = false)]
	pub source: Option<String>,
	pub origin: Option<EmailSendOrigin>,
}

/// The same email as `GET /v1/{log_id}` embeds it under `email`: every
/// column, in table order, as the TypeScript controller spread the row
/// (that field's schema was `t.Any`, so nothing was dropped).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailLogRawEntry {
	pub id: String,
	pub message_id: String,
	pub rfc_message_id: Option<String>,
	pub organization_id: String,
	pub domain_id: String,
	pub user_id: Option<String>,
	pub apikey_id: Option<String>,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Value,
	pub cc_emails: Option<Value>,
	pub bcc_emails: Option<Value>,
	pub reply_to: Option<String>,
	pub subject: String,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub raw_message: Option<String>,
	pub attachments: Value,
	pub idempotency_key: Option<String>,
	pub status: String,
	pub priority: String,
	pub source: String,
	pub tags: Value,
	pub error_message: Option<String>,
	pub provider: String,
	pub provider_message_id: Option<String>,
	pub size: i64,
	pub headers: Option<Value>,
	pub sent_at: Option<String>,
	pub delivered_at: Option<String>,
	pub failed_at: Option<String>,
	pub created_at: String,
	pub updated_at: String,
	pub events: Vec<EmailEventLine>,
	pub origin: Option<EmailSendOrigin>,
}

impl EmailLogRawEntry {
	pub fn new(
		row: EmailLogRow,
		events: Vec<EmailEventRow>,
		source: String,
		origin: Option<EmailSendOrigin>,
	) -> Self {
		use crate::js::iso;
		Self {
			id: row.id,
			message_id: row.message_id,
			rfc_message_id: row.rfc_message_id,
			organization_id: row.organization_id,
			domain_id: row.domain_id,
			user_id: row.user_id,
			apikey_id: row.apikey_id,
			from_email: row.from_email,
			from_name: row.from_name,
			to_emails: row.to_emails,
			cc_emails: row.cc_emails.filter(|v| !v.is_null()),
			bcc_emails: row.bcc_emails.filter(|v| !v.is_null()),
			reply_to: row.reply_to,
			subject: row.subject,
			text_body: row.text_body,
			html_body: row.html_body,
			raw_message: row.raw_message,
			attachments: crate::js::or_empty_array(row.attachments),
			idempotency_key: row.idempotency_key,
			status: row.status,
			priority: row.priority,
			source,
			tags: row.tags,
			error_message: row.error_message,
			provider: row.provider,
			provider_message_id: row.provider_message_id,
			size: row.size,
			headers: row.headers.filter(|v| !v.is_null()),
			sent_at: row.sent_at.map(iso),
			delivered_at: row.delivered_at.map(iso),
			failed_at: row.failed_at.map(iso),
			created_at: iso(row.created_at),
			updated_at: iso(row.updated_at),
			events: events.into_iter().map(EmailEventLine::new).collect(),
			origin,
		}
	}
}

impl From<EmailLogRawEntry> for EmailLogFullEntry {
	fn from(raw: EmailLogRawEntry) -> Self {
		let attachments = raw
			.attachments
			.as_array()
			.map(|items| items.iter().map(EmailLogAttachment::project).collect())
			.unwrap_or_default();
		Self {
			id: raw.id,
			message_id: raw.message_id,
			organization_id: raw.organization_id,
			domain_id: raw.domain_id,
			from_email: raw.from_email,
			from_name: raw.from_name,
			to_emails: raw.to_emails,
			cc_emails: raw.cc_emails,
			bcc_emails: raw.bcc_emails,
			reply_to: raw.reply_to,
			subject: raw.subject,
			text_body: raw.text_body,
			html_body: raw.html_body,
			raw_message: raw.raw_message,
			status: raw.status,
			error_message: raw.error_message,
			provider: raw.provider,
			size: raw.size,
			headers: raw.headers,
			sent_at: raw.sent_at,
			delivered_at: raw.delivered_at,
			failed_at: raw.failed_at,
			created_at: raw.created_at,
			updated_at: raw.updated_at,
			attachments: Some(attachments),
			events: Some(raw.events),
			source: Some(raw.source),
			origin: raw.origin,
		}
	}
}

// ─── Stats and engagement ──────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct BounceBreakdown {
	pub transient: Vec<i64>,
	pub permanent: Vec<i64>,
	pub undetermined: Vec<i64>,
}

#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailStatsResponse {
	pub dates: Vec<String>,
	pub sent: Vec<i64>,
	pub delivered: Vec<i64>,
	pub bounced: Vec<i64>,
	pub complaint: Vec<i64>,
	pub opened: Vec<i64>,
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(nullable = false)]
	pub unsubscribed: Option<Vec<i64>>,
	#[serde(serialize_with = "js_numbers")]
	pub rate: Vec<f64>,
	pub bounce_breakdown: BounceBreakdown,
}

impl EmailStatsResponse {
	pub fn from_rows(rows: Vec<EmailStatsRow>) -> Self {
		let mut result = Self::default();
		for row in rows {
			result.dates.push(row.date);
			result.sent.push(row.sent);
			result.delivered.push(row.delivered);
			result.bounced.push(row.bounced);
			result.complaint.push(row.spam);
			result.opened.push(row.opened);
			result.bounce_breakdown.permanent.push(row.permanent);
			result.bounce_breakdown.transient.push(row.transient);
			result.bounce_breakdown.undetermined.push(row.undetermined);
			let rate = if row.sent > 0 {
				(row.delivered as f64 / row.sent as f64) * 100.0
			} else {
				0.0
			};
			// Math.round(rate * 100) / 100 (rate is never negative).
			result.rate.push((rate * 100.0 + 0.5).floor() / 100.0);
		}
		result
	}
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct EngagementBucket {
	pub name: String,
	/// Distinct emails
	pub count: i32,
}

#[derive(Debug, Clone, Default, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct EngagementTotals {
	/// Emails opened by a person
	pub opens: i32,
	/// Emails only opened by Apple Mail Privacy Protection or a security scanner
	#[sqlx(rename = "machine_opens")]
	pub machine_opens: i32,
	/// Emails with a click by a person
	pub clicks: i32,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BestTime {
	/// 0 = Monday
	pub day: usize,
	pub hour: usize,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BestTimeSection {
	pub time_zone: String,
	/// 7 rows (Monday first) by 24 hours: first human open of each email
	pub heatmap: Vec<Vec<i64>>,
	#[schema(required = true)]
	pub best: Option<BestTime>,
	pub sample_size: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EngagementResponse {
	#[schema(schema_with = engagement_literal)]
	pub object: &'static str,
	pub totals: EngagementTotals,
	/// Email client or provider of human opens
	pub clients: Vec<EngagementBucket>,
	pub devices: Vec<EngagementBucket>,
	/// ISO 3166-1 alpha-2 country codes
	pub countries: Vec<EngagementBucket>,
	pub best_time: BestTimeSection,
}

// ─── Contacts ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContactActivityEvent {
	pub id: String,
	#[serde(rename = "type")]
	pub kind: String,
	#[schema(schema_with = any_json_or_null, required = true)]
	pub metadata: Option<Value>,
	pub created_at: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContactActivityEmailEntry {
	pub id: String,
	pub subject: String,
	pub from_email: String,
	#[schema(value_type = Vec<String>)]
	pub to_emails: Value,
	pub status: String,
	#[schema(required = true)]
	pub sent_at: Option<String>,
	#[schema(required = true)]
	pub delivered_at: Option<String>,
	#[schema(required = true)]
	pub failed_at: Option<String>,
	#[schema(required = true)]
	pub error_message: Option<String>,
	pub created_at: String,
	pub events: Vec<ContactActivityEvent>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContactActivityResponse {
	#[schema(schema_with = contact_activity_literal)]
	pub object: &'static str,
	pub email: String,
	pub data: Vec<ContactActivityEmailEntry>,
	pub total: i64,
	pub page: i64,
	pub limit: i64,
	/// Whether more results exist after this page.
	pub has_more: bool,
	/// Pass as `cursor` to fetch the next page. `null` on the last page.
	#[schema(required = true)]
	pub next_cursor: Option<String>,
	pub stats: EngagementInputs,
	pub engagement: Engagement,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContactHistoryEntry {
	pub id: String,
	pub event: String,
	pub action: String,
	#[schema(format = DateTime)]
	pub created_at: String,
	#[schema(required = true)]
	pub actor_type: Option<String>,
	#[schema(required = true)]
	pub actor_id: Option<String>,
	/// Resolved display name for the actor (user name or API key name).
	#[schema(required = true)]
	pub actor_name: Option<String>,
	/// Optional avatar URL when the actor is a user.
	#[schema(required = true)]
	pub actor_image: Option<String>,
	pub title: String,
	#[schema(required = true)]
	pub summary: Option<String>,
	#[schema(required = true)]
	pub changes: Option<Vec<ContactHistoryChange>>,
	#[schema(schema_with = any_json_or_null, required = true)]
	pub request_body: Value,
	#[schema(schema_with = any_json)]
	pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContactHistoryResponse {
	#[schema(schema_with = contact_history_literal)]
	pub object: &'static str,
	pub contact_id: String,
	pub data: Vec<ContactHistoryEntry>,
	pub total: i64,
	pub page: i64,
	pub limit: i64,
	/// Whether more results exist after this page.
	pub has_more: bool,
	/// Pass as `cursor` to fetch the next page. `null` on the last page.
	#[schema(required = true)]
	pub next_cursor: Option<String>,
}

// ─── Onboarding ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OnboardingDashboardResponse {
	pub object: &'static str,
	pub updated: bool,
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(nullable = false)]
	pub reason: Option<&'static str>,
	pub organization_id: String,
	pub apikey_id: String,
	pub count: usize,
	pub ids: Vec<String>,
}

// Documentation only; read by `validate::onboarding_body`.
#[derive(Debug, Clone, serde::Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct OnboardingDashboardBody {
	#[schema(min_length = 1)]
	pub api_key: String,
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;
	use serde_json::json;

	use super::*;

	fn at() -> NaiveDateTime {
		NaiveDate::from_ymd_opt(2026, 3, 29)
			.unwrap()
			.and_hms_micro_opt(10, 0, 0, 123_456)
			.unwrap()
	}

	fn activity_row() -> ActivityLogRow {
		ActivityLogRow {
			id: "req_1".into(),
			event: "contact.updated".into(),
			level: "info".into(),
			trace_id: None,
			metadata: Value::Null,
			request_details: json!({"method": "PATCH"}),
			request_body: json!({}),
			status_code: Some(0),
			created_at: at().and_utc(),
			actor_type: String::new(),
			actor_id: Some(String::new()),
			resource_type: "contact".into(),
			resource_id: Some("ct_1".into()),
			service: "contacts".into(),
			action: "updated".into(),
			ip_address: None,
			user_agent: None,
			environment: "production".into(),
		}
	}

	#[test]
	fn log_entries_match_the_typescript_shape() {
		let json = serde_json::to_string(&LogEntry::new(activity_row())).unwrap();
		assert_eq!(
			json,
			r#"{"uuid":"req_1","event":"contact.updated","level":"info","trace_id":null,"metadata":{},"status_code":0,"created_at":"2026-03-29T10:00:00.123Z","requestDetails":{"method":"PATCH"},"request_body":{},"actor_type":null,"actor_id":null,"resource_type":"contact","resource_id":"ct_1","service":"contacts","action":"updated","ip_address":null,"user_agent":null,"environment":"production"}"#
		);
		// The detail view reads a 0 status as null and omits a missing email.
		let detail = serde_json::to_value(LogDetail::new(activity_row(), None)).unwrap();
		assert_eq!(detail["status_code"], Value::Null);
		assert!(detail.get("email").is_none());
	}

	#[test]
	fn stats_rates_round_to_two_decimals() {
		let row = |sent, delivered| EmailStatsRow {
			date: "2026-01-01T00:00:00.000Z".into(),
			sent,
			delivered,
			bounced: 0,
			spam: 0,
			permanent: 0,
			transient: 0,
			undetermined: 0,
			opened: 0,
		};
		let stats = EmailStatsResponse::from_rows(vec![row(3, 2), row(0, 0), row(4, 4), row(3, 1)]);
		let json = serde_json::to_value(&stats).unwrap();
		assert_eq!(json["rate"], json!([66.67, 0, 100, 33.33]));
		assert!(json.get("unsubscribed").is_none());
		assert_eq!(
			json["bounceBreakdown"],
			json!({"transient": [0, 0, 0, 0], "permanent": [0, 0, 0, 0], "undetermined": [0, 0, 0, 0]})
		);
	}

	#[test]
	fn attachments_keep_the_documented_fields() {
		let attachment = EmailLogAttachment::project(&json!({
			"id": "att_1", "filename": "a.pdf", "contentType": "application/pdf",
			"size": 12, "storagePath": "uploads/a.pdf", "contentId": null, "secret": "x"
		}));
		assert_eq!(
			serde_json::to_string(&attachment).unwrap(),
			r#"{"id":"att_1","filename":"a.pdf","contentType":"application/pdf","size":12,"storagePath":"uploads/a.pdf","contentId":null}"#
		);
	}
}
