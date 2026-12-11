//! Response bodies (field names and order as the TypeScript service sends
//! them), request bodies, and the database rows they are built from.

use std::collections::BTreeMap;

use chrono::{NaiveDateTime, SecondsFormat};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

use crate::config::MASKED_WEBHOOK_SECRET;

/// Like `Date.toISOString()`: UTC, millisecond precision, `Z`.
pub fn iso(at: NaiveDateTime) -> String {
	at.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn iso_opt(at: Option<NaiveDateTime>) -> Option<String> {
	at.map(iso)
}

// ---------------------------------------------------------------- rows

/// A `webhook` row joined with its creator. The secret column is never
/// selected here; only the reveal path reads it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WebhookRow {
	pub id: String,
	pub name: String,
	pub url: String,
	pub status: String,
	pub custom_headers: Option<Value>,
	pub rate_limit_enabled: bool,
	pub max_requests_per_minute: i32,
	pub max_retries: i32,
	pub retry_backoff_multiplier: i32,
	pub filtering_options: Option<Value>,
	pub last_triggered_at: Option<NaiveDateTime>,
	pub success_count: i32,
	pub failure_count: i32,
	pub consecutive_failures: i32,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
	pub creator_id: Option<String>,
	pub creator_name: Option<String>,
	pub creator_email: Option<String>,
	pub creator_image: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeliveryRow {
	pub id: String,
	pub webhook_id: String,
	pub webhook_event_id: Option<String>,
	pub replay_of_delivery_id: Option<String>,
	pub event_type: String,
	pub event_data: Value,
	pub status: String,
	pub request_url: String,
	pub request_headers: Option<Value>,
	pub request_body: Option<Value>,
	pub response_status: Option<i32>,
	pub response_body: Option<String>,
	pub response_headers: Option<Value>,
	pub attempt_number: i32,
	pub max_attempts: i32,
	pub next_retry_at: Option<NaiveDateTime>,
	pub last_attempt_at: Option<NaiveDateTime>,
	pub error_message: Option<String>,
	pub error_details: Option<Value>,
	pub completed_at: Option<NaiveDateTime>,
	pub duration_ms: Option<i32>,
	pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AttemptRow {
	pub id: String,
	pub webhook_delivery_id: String,
	pub attempt_number: i32,
	pub status: String,
	pub response_status: Option<i32>,
	pub response_body: Option<String>,
	pub response_headers: Option<Value>,
	pub duration_ms: Option<i32>,
	pub error_message: Option<String>,
	pub created_at: NaiveDateTime,
}

/// What a replay needs from the original delivery and its webhook.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReplaySource {
	pub id: String,
	pub webhook_id: String,
	pub webhook_event_id: Option<String>,
	pub event_type: String,
	pub event_data: Value,
	pub webhook_status: String,
	pub webhook_url: String,
	pub webhook_max_retries: i32,
	pub webhook_deleted: bool,
}

// ---------------------------------------------------------------- responses

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CreatedBy {
	pub id: String,
	pub name: Option<String>,
	pub email: String,
	pub image: Option<String>,
}

/// 7-day delivery health, list only.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Health {
	pub success_series: Vec<i64>,
	pub failure_series: Vec<i64>,
	pub success_count_7d: i64,
	pub failure_count_7d: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WebhookResponse {
	/// Unique webhook identifier
	pub id: String,
	pub name: String,
	pub url: String,
	/// Signing secret. Plaintext only in the create response; masked
	/// everywhere else (use the reveal endpoint).
	pub secret: String,
	#[schema(example = "active")]
	pub status: String,
	#[schema(value_type = Option<BTreeMap<String, String>>)]
	pub custom_headers: Option<Value>,
	pub rate_limit_enabled: bool,
	pub max_requests_per_minute: i32,
	pub max_retries: i32,
	pub retry_backoff_multiplier: i32,
	#[schema(value_type = Option<Object>)]
	pub filtering_options: Option<Value>,
	pub last_triggered_at: Option<String>,
	pub success_count: i32,
	pub failure_count: i32,
	pub consecutive_failures: i32,
	/// Daily successful delivery counts for the last 7 days (oldest first). List only.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub health_series: Option<Vec<i64>>,
	/// Daily failed delivery counts for the last 7 days (oldest first). List only.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub health_failure_series: Option<Vec<i64>>,
	/// Successful deliveries in the last 7 days. List only.
	#[serde(
		rename = "healthSuccessCount7d",
		skip_serializing_if = "Option::is_none"
	)]
	pub health_success_count_7d: Option<i64>,
	/// Failed deliveries in the last 7 days. List only.
	#[serde(
		rename = "healthFailureCount7d",
		skip_serializing_if = "Option::is_none"
	)]
	pub health_failure_count_7d: Option<i64>,
	/// Subscribed event IDs (includes inactive/legacy if already stored)
	pub events: Vec<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub created_by: Option<CreatedBy>,
	pub created_at: String,
	pub updated_at: String,
}

impl WebhookResponse {
	/// The body for `row`, with the secret masked and no health fields.
	pub fn masked(row: WebhookRow, events: Vec<String>) -> Self {
		let created_by = match (row.creator_id, row.creator_email) {
			(Some(id), Some(email)) => Some(CreatedBy {
				id,
				name: row.creator_name,
				email,
				image: row.creator_image,
			}),
			_ => None,
		};
		Self {
			id: row.id,
			name: row.name,
			url: row.url,
			secret: MASKED_WEBHOOK_SECRET.to_string(),
			status: row.status,
			custom_headers: row.custom_headers.filter(|v| !v.is_null()),
			rate_limit_enabled: row.rate_limit_enabled,
			max_requests_per_minute: row.max_requests_per_minute,
			max_retries: row.max_retries,
			retry_backoff_multiplier: row.retry_backoff_multiplier,
			filtering_options: row.filtering_options.filter(|v| !v.is_null()),
			last_triggered_at: iso_opt(row.last_triggered_at),
			success_count: row.success_count,
			failure_count: row.failure_count,
			consecutive_failures: row.consecutive_failures,
			health_series: None,
			health_failure_series: None,
			health_success_count_7d: None,
			health_failure_count_7d: None,
			events,
			created_by,
			created_at: iso(row.created_at),
			updated_at: iso(row.updated_at),
		}
	}

	pub fn with_health(mut self, health: Health) -> Self {
		self.health_series = Some(health.success_series);
		self.health_failure_series = Some(health.failure_series);
		self.health_success_count_7d = Some(health.success_count_7d);
		self.health_failure_count_7d = Some(health.failure_count_7d);
		self
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WebhookListResponse {
	pub webhooks: Vec<WebhookResponse>,
	pub total: i64,
	pub page: u64,
	pub limit: u64,
	/// Whether more results exist after this page.
	pub has_more: bool,
	/// Cursor for the next page, or null on the last page.
	pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct WebhookSecretResponse {
	/// Webhook identifier
	pub id: String,
	/// Plaintext signing secret
	pub secret: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DeleteWebhookResponse {
	/// Deleted webhook identifier
	pub id: String,
	/// Success message
	pub message: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TriggerWebhookResponse {
	pub success: bool,
	pub message: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RetryDeliveryResponse {
	pub success: bool,
	pub message: String,
	pub new_delivery_id: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryAttemptResponse {
	/// Attempt identifier
	pub id: String,
	pub attempt_number: i32,
	pub status: String,
	pub response_status: Option<i32>,
	pub response_body: Option<String>,
	#[schema(value_type = Option<BTreeMap<String, String>>)]
	pub response_headers: Option<Value>,
	pub duration_ms: Option<i32>,
	pub error_message: Option<String>,
	pub created_at: String,
	/// `automatic` = worker retry; `manual` = user resend (replay delivery).
	pub source: &'static str,
	/// True when this is not the first attempt on the original delivery.
	pub retried_automatically: bool,
	/// Sort key (millisecond timestamp); not serialized.
	#[serde(skip)]
	#[schema(ignore)]
	pub sort_at: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryResponse {
	pub id: String,
	pub webhook_id: String,
	pub webhook_event_id: Option<String>,
	/// Original delivery this row replays, if any
	pub replay_of_delivery_id: Option<String>,
	pub event_type: String,
	#[schema(value_type = Object)]
	pub event_data: Value,
	pub status: String,
	pub request_url: String,
	#[schema(value_type = Option<BTreeMap<String, String>>)]
	pub request_headers: Option<Value>,
	#[schema(value_type = Option<Object>)]
	pub request_body: Option<Value>,
	pub response_status: Option<i32>,
	pub response_body: Option<String>,
	#[schema(value_type = Option<BTreeMap<String, String>>)]
	pub response_headers: Option<Value>,
	pub attempt_number: i32,
	pub max_attempts: i32,
	pub next_retry_at: Option<String>,
	pub last_attempt_at: Option<String>,
	pub error_message: Option<String>,
	#[schema(value_type = Option<Object>)]
	pub error_details: Option<Value>,
	pub completed_at: Option<String>,
	pub duration_ms: Option<i32>,
	pub created_at: String,
	/// Worker retries and manual resends for this delivery, newest first.
	pub attempts: Vec<DeliveryAttemptResponse>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryListResponse {
	pub deliveries: Vec<DeliveryResponse>,
	pub total: i64,
	pub page: u64,
	pub limit: u64,
	pub has_more: bool,
	pub next_cursor: Option<String>,
}

// ---------------------------------------------------------------- requests

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(example = json!({
	"description": "My Webhook",
	"url": "https://example.com/webhooks/reloop",
	"events": ["email.sent", "email.delivered", "domain.create"]
}))]
pub struct CreateWebhookBody {
	/// Webhook description (stored as its name)
	pub description: String,
	/// Webhook URL
	pub url: String,
	/// Array of active event IDs to subscribe to
	pub events: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(example = json!({
	"name": "Payments Webhook",
	"status": "paused",
	"events": ["email.sent", "email.delivered"],
	"maxRetries": 5
}))]
pub struct UpdateWebhookBody {
	pub description: Option<String>,
	pub name: Option<String>,
	pub url: Option<String>,
	pub events: Option<Vec<String>>,
	/// Webhook secret for HMAC signature verification (owners/admins only)
	pub secret: Option<String>,
	/// `active`, `paused` or `disabled`
	pub status: Option<String>,
	pub custom_headers: Option<BTreeMap<String, String>>,
	pub rate_limit_enabled: Option<bool>,
	/// 1 to 1000
	pub max_requests_per_minute: Option<f64>,
	/// 0 to 10
	pub max_retries: Option<f64>,
	/// 1 to 10
	pub retry_backoff_multiplier: Option<f64>,
	#[schema(value_type = Option<Object>)]
	pub filtering_options: Option<serde_json::Map<String, Value>>,
}

/// Validated update: integers checked and converted.
#[derive(Debug, Clone, Default)]
pub struct WebhookChanges {
	pub name: Option<String>,
	pub url: Option<String>,
	pub events: Option<Vec<String>>,
	/// Already encrypted.
	pub secret: Option<String>,
	pub status: Option<String>,
	pub custom_headers: Option<Value>,
	pub rate_limit_enabled: Option<bool>,
	pub max_requests_per_minute: Option<i32>,
	pub max_retries: Option<i32>,
	pub retry_backoff_multiplier: Option<i32>,
	pub filtering_options: Option<Value>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[schema(example = json!({
	"event": "domain.create",
	"payload": {"domainId": "dom_123456789", "domain": "example.com"}
}))]
pub struct TriggerWebhookBody {
	/// Any catalog event ID
	pub event: String,
	/// Event payload (becomes envelope.data)
	#[schema(value_type = Object)]
	pub payload: serde_json::Map<String, Value>,
}

/// `GET /v1` query (documentation; parsing is in `validate.rs`).
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub struct ListWebhooksQueryDoc {
	/// Opaque cursor from a previous response's `nextCursor`. Returns the page
	/// after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination.
	cursor: Option<String>,
	/// Page number (default 1)
	page: Option<u64>,
	/// Page size, 1 to 100 (default 10)
	limit: Option<u64>,
	/// `active`, `paused`, `disabled` or `failed`
	status: Option<String>,
	/// Ignored; the organization comes from the credential.
	#[param(rename = "organizationId")]
	organization_id: Option<String>,
	/// Ignored.
	#[param(rename = "userId")]
	user_id: Option<String>,
}

/// `GET /v1/{webhook_id}/deliveries` query (documentation).
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub struct ListDeliveriesQueryDoc {
	/// Opaque cursor from a previous response's `nextCursor`.
	cursor: Option<String>,
	page: Option<u64>,
	limit: Option<u64>,
	/// `pending`, `success`, `failed`, `retrying` or empty for all
	status: Option<String>,
}
