//! Request and response bodies of the abuse routes, and the rows they read.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use utoipa::{IntoParams, ToSchema};

/// `GET /v1/abuse/queue?status=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum QueueStatus {
	/// Organizations with open events that are not restricted (default).
	#[default]
	Open,
	/// Restricted organizations.
	Restricted,
	/// Both, plus organizations whose events were all reviewed.
	All,
}

/// `GET /v1/abuse/queue` query.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct QueueQuery {
	/// `open` (default), `restricted` or `all`.
	pub status: Option<QueueStatus>,
	/// Matches the organization's name, slug or id.
	pub q: Option<String>,
	/// 1-200, default 50.
	pub limit: Option<i64>,
	/// 0-10000, default 0.
	pub offset: Option<i64>,
}

/// One organization's queue row as read from Postgres.
#[derive(Debug, Clone, FromRow)]
pub struct QueueRow {
	pub organization_id: String,
	pub name: String,
	pub status: String,
	pub restricted_at: Option<DateTime<Utc>>,
	pub restricted_by: Option<String>,
	pub restriction_message: Option<String>,
	pub restriction_reason: Option<String>,
	pub open_events: i64,
	pub high_events_24h: i64,
	pub strong_evidence: bool,
	pub last_event_at: Option<DateTime<Utc>>,
}

/// An organization's current restriction.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RestrictionInfo {
	#[serde(serialize_with = "crate::models::ts_utc")]
	#[schema(value_type = String, format = DateTime)]
	pub at: DateTime<Utc>,
	/// `auto` or the platform admin's user id.
	pub by: Option<String>,
	/// Shown to the customer.
	pub message: Option<String>,
	/// Internal.
	pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueueItem {
	pub organization_id: String,
	pub name: String,
	/// `active`, `suspended` or `deleted`.
	pub status: String,
	pub restricted: Option<RestrictionInfo>,
	pub open_events: i64,
	pub high_events_24h: i64,
	/// Any event not dismissed carries strong evidence.
	pub strong_evidence: bool,
	#[serde(serialize_with = "crate::models::ts_utc_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub last_event_at: Option<DateTime<Utc>>,
	/// Most frequent reason codes of the last 30 days, at most three.
	pub top_reasons: Vec<String>,
	/// The spam-risk score (`/v1/spam/organizations/{id}`), when scored.
	pub risk_score: Option<i64>,
	pub risk_level: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, ToSchema, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct QueueStats {
	/// Unrestricted organizations with open events.
	pub open_orgs: i64,
	pub restricted_orgs: i64,
	/// Events since midnight UTC.
	pub events_today: i64,
	/// Automatic restrictions since midnight UTC.
	pub auto_restrictions_today: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct QueueResponse {
	pub items: Vec<QueueItem>,
	pub total: i64,
	pub stats: QueueStats,
}

/// `abuse_event.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum EventStatus {
	Open,
	Dismissed,
	Actioned,
}

impl EventStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Open => "open",
			Self::Dismissed => "dismissed",
			Self::Actioned => "actioned",
		}
	}
}

/// `abuse_event.severity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum EventSeverity {
	Medium,
	High,
}

impl EventSeverity {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Medium => "medium",
			Self::High => "high",
		}
	}
}

/// `GET /v1/abuse/events` query.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(rename_all = "camelCase")]
pub struct EventsQuery {
	pub organization_id: Option<String>,
	/// `open`, `dismissed` or `actioned`.
	pub status: Option<EventStatus>,
	/// `medium` or `high`.
	pub severity: Option<EventSeverity>,
	/// 1-200, default 50.
	pub limit: Option<i64>,
	/// 0-10000, default 0.
	pub offset: Option<i64>,
}

/// One `abuse_event` row with its organization's name.
#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AbuseEventItem {
	pub id: String,
	pub organization_id: String,
	pub organization_name: Option<String>,
	pub email_log_id: Option<String>,
	/// `api`, `smtp` or `reputation`.
	pub source: String,
	/// `medium` or `high`.
	pub severity: String,
	/// `blocked` or `allowed`.
	pub action: String,
	pub strong_evidence: bool,
	#[schema(value_type = Vec<String>)]
	pub reasons: Value,
	/// Machine codes, e.g. `credential_form`, `dbl_link:<host>:<code>`.
	#[schema(value_type = Vec<String>)]
	pub evidence: Value,
	pub from_email: Option<String>,
	pub subject: Option<String>,
	pub recipient_count: Option<i32>,
	#[schema(value_type = Vec<String>)]
	pub urls: Value,
	/// Plain text, at most 2000 characters.
	pub body_excerpt: Option<String>,
	/// `open`, `dismissed` or `actioned`.
	pub status: String,
	pub reviewed_by: Option<String>,
	#[serde(serialize_with = "crate::models::ts_utc_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub reviewed_at: Option<DateTime<Utc>>,
	pub review_note: Option<String>,
	#[serde(serialize_with = "crate::models::ts_utc")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct EventsResponse {
	pub items: Vec<AbuseEventItem>,
	pub total: i64,
}

/// `POST /v1/abuse/organizations/{organizationId}/restrict`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RestrictBody {
	/// Shown to the customer (1-1000 characters).
	pub message: String,
	/// Internal, for admins (1-500 characters).
	pub reason: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RestrictResponse {
	pub success: bool,
	#[serde(serialize_with = "crate::models::ts_utc")]
	#[schema(value_type = String, format = DateTime)]
	pub restricted_at: DateTime<Utc>,
}

/// `POST /v1/abuse/organizations/{organizationId}/lift`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct LiftBody {
	/// Internal (1-500 characters).
	pub reason: String,
}

/// `POST /v1/abuse/events/{eventId}/dismiss`.
#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct DismissBody {
	/// Internal review note (at most 500 characters).
	#[serde(default)]
	pub note: Option<String>,
}
