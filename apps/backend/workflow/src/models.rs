//! Database rows, request bodies and response bodies. JSON field names and
//! shapes are the TS service's (`automation.model.ts`,
//! `custom-event.model.ts`, the `*.mappers.ts`).

use chrono::{NaiveDateTime, SecondsFormat};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::{IntoParams, ToSchema};

use crate::graph::{
	AutomationGraph,
	steps::{AutomationConnection, AutomationStep, ConnectionInput, StepInput, graph_to_steps},
};

/// `Date.toISOString()` of a `timestamp` column (UTC wall time).
pub fn iso(at: NaiveDateTime) -> String {
	at.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn iso_opt(at: Option<NaiveDateTime>) -> Option<String> {
	at.map(iso)
}

// ---- Rows ------------------------------------------------------------------

/// An `automation` row (enums read as text).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AutomationRow {
	pub id: String,
	pub organization_id: String,
	pub name: String,
	pub description: Option<String>,
	pub status: String,
	pub trigger_event: Option<String>,
	pub graph: Value,
	pub active_version_id: Option<String>,
	pub reentry: String,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// An `automation_enrollment` row with its contact's name and email.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EnrollmentRow {
	pub id: String,
	pub automation_id: String,
	pub version_id: String,
	pub contact_id: String,
	pub status: String,
	pub current_node_id: Option<String>,
	pub context: Value,
	pub enrolled_at: NaiveDateTime,
	pub completed_at: Option<NaiveDateTime>,
	pub cancelled_at: Option<NaiveDateTime>,
	pub replaced_by_enrollment_id: Option<String>,
	pub updated_at: NaiveDateTime,
	pub contact_email: Option<String>,
	pub contact_first_name: Option<String>,
	pub contact_last_name: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct StepRunRow {
	pub id: String,
	pub node_id: String,
	pub node_type: String,
	pub status: String,
	pub scheduled_for: NaiveDateTime,
	pub started_at: Option<NaiveDateTime>,
	pub finished_at: Option<NaiveDateTime>,
	pub email_log_id: Option<String>,
	pub error: Option<String>,
	pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CustomEventRow {
	pub id: String,
	pub organization_id: String,
	pub name: String,
	pub key: String,
	pub description: Option<String>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PropertyRow {
	pub id: String,
	pub event_id: String,
	pub name: String,
	pub property_type: String,
	pub required: bool,
	pub default_value: Option<String>,
	pub description: Option<String>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// A `contact` row, as enrollment needs it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ContactRow {
	pub id: String,
	pub organization_id: String,
	pub email: String,
	pub status: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	pub suppression_reason: Option<String>,
	pub deleted_at: Option<NaiveDateTime>,
}

// ---- Automation responses ---------------------------------------------------

#[derive(Debug, Clone, Copy, ToSchema)]
#[schema(as = AutomationStatus)]
#[allow(dead_code)] // documentation only
pub enum AutomationStatusDoc {
	#[schema(rename = "draft")]
	Draft,
	#[schema(rename = "active")]
	Active,
	#[schema(rename = "paused")]
	Paused,
}

/// What tracking the trigger again does for a contact who already went
/// through it. "once" (the default): nothing, each contact goes through it
/// once. "restart": starts it again and cancels a run still in progress.
/// "parallel": starts it again alongside any run in progress. Takes effect
/// right away, without re-activating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Reentry {
	Once,
	Restart,
	Parallel,
}

impl Reentry {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Once => "once",
			Self::Restart => "restart",
			Self::Parallel => "parallel",
		}
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutomationResponse {
	pub id: String,
	pub organization_id: String,
	pub name: String,
	pub description: Option<String>,
	#[schema(value_type = AutomationStatusDoc)]
	pub status: String,
	pub trigger_event: Option<String>,
	pub steps: Vec<AutomationStep>,
	pub connections: Vec<AutomationConnection>,
	pub graph: AutomationGraph,
	pub active_version_id: Option<String>,
	#[schema(value_type = Reentry)]
	pub reentry: String,
	pub created_at: String,
	pub updated_at: String,
}

impl AutomationResponse {
	/// `mapAutomation`.
	pub fn new(row: &AutomationRow) -> Self {
		let graph = AutomationGraph::from_stored(&row.graph);
		let (steps, connections) = graph_to_steps(&graph);
		Self {
			id: row.id.clone(),
			organization_id: row.organization_id.clone(),
			name: row.name.clone(),
			description: row.description.clone(),
			status: row.status.clone(),
			trigger_event: row.trigger_event.clone(),
			steps,
			connections,
			graph,
			active_version_id: row.active_version_id.clone(),
			reentry: row.reentry.clone(),
			created_at: iso(row.created_at),
			updated_at: iso(row.updated_at),
		}
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AutomationListResponse {
	pub automations: Vec<AutomationResponse>,
	pub total: i64,
	pub page: i64,
	pub limit: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DeleteResponse {
	pub success: bool,
	pub id: String,
}

#[derive(Debug, Clone, Copy, ToSchema)]
#[schema(as = EnrollmentStatus)]
#[allow(dead_code)] // documentation only
pub enum EnrollmentStatusDoc {
	#[schema(rename = "active")]
	Active,
	#[schema(rename = "completed")]
	Completed,
	#[schema(rename = "cancelled")]
	Cancelled,
	#[schema(rename = "failed")]
	Failed,
}

#[derive(Debug, Clone, Copy, ToSchema)]
#[schema(as = StepRunStatus)]
#[allow(dead_code)] // documentation only
pub enum StepRunStatusDoc {
	#[schema(rename = "pending")]
	Pending,
	#[schema(rename = "running")]
	Running,
	#[schema(rename = "completed")]
	Completed,
	#[schema(rename = "skipped")]
	Skipped,
	#[schema(rename = "failed")]
	Failed,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnrollmentResponse {
	pub id: String,
	pub automation_id: String,
	pub contact_id: String,
	pub contact_email: Option<String>,
	pub contact_first_name: Option<String>,
	pub contact_last_name: Option<String>,
	#[schema(value_type = EnrollmentStatusDoc)]
	pub status: String,
	pub current_node_id: Option<String>,
	pub enrolled_at: String,
	pub completed_at: Option<String>,
	pub cancelled_at: Option<String>,
	/// The newer run that cancelled this one (re-entry "restart"), or null.
	pub replaced_by_enrollment_id: Option<String>,
	/// When it completed, was cancelled or failed.
	pub ended_at: Option<String>,
}

impl EnrollmentResponse {
	/// `mapEnrollment`.
	pub fn new(row: &EnrollmentRow) -> Self {
		// Failed runs have no timestamp of their own; their last update is when.
		let ended = row
			.completed_at
			.or(row.cancelled_at)
			.or((row.status == "failed").then_some(row.updated_at));
		Self {
			id: row.id.clone(),
			automation_id: row.automation_id.clone(),
			contact_id: row.contact_id.clone(),
			contact_email: row.contact_email.clone(),
			contact_first_name: row.contact_first_name.clone(),
			contact_last_name: row.contact_last_name.clone(),
			status: row.status.clone(),
			current_node_id: row.current_node_id.clone(),
			enrolled_at: iso(row.enrolled_at),
			completed_at: iso_opt(row.completed_at),
			cancelled_at: iso_opt(row.cancelled_at),
			replaced_by_enrollment_id: row.replaced_by_enrollment_id.clone(),
			ended_at: iso_opt(ended),
		}
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnrollResponse {
	pub enrollment: EnrollmentResponse,
	pub contact_created: bool,
	pub delay_ms: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnrollmentListResponse {
	pub enrollments: Vec<EnrollmentResponse>,
	pub total: i64,
	pub page: i64,
	pub limit: i64,
	/// Whether more results exist after this page.
	pub has_more: bool,
	/// Pass as `cursor` to fetch the next page. `null` on the last page.
	pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StepRunResponse {
	pub id: String,
	pub node_id: String,
	pub node_type: String,
	#[schema(value_type = StepRunStatusDoc)]
	pub status: String,
	pub scheduled_for: String,
	pub started_at: Option<String>,
	pub finished_at: Option<String>,
	pub email_log_id: Option<String>,
	pub error: Option<String>,
	/// When the step was scheduled (a delay starts waiting here).
	pub created_at: String,
}

impl StepRunResponse {
	/// `mapStepRun`.
	pub fn new(row: &StepRunRow) -> Self {
		Self {
			id: row.id.clone(),
			node_id: row.node_id.clone(),
			node_type: row.node_type.clone(),
			status: row.status.clone(),
			scheduled_for: iso(row.scheduled_for),
			started_at: iso_opt(row.started_at),
			finished_at: iso_opt(row.finished_at),
			email_log_id: row.email_log_id.clone(),
			error: row.error.clone(),
			created_at: iso(row.created_at),
		}
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StepEmailResponse {
	pub from: Option<String>,
	pub to: String,
	pub subject: String,
	pub template_id: Option<String>,
	pub template_name: Option<String>,
	pub html: Option<String>,
	/// True once it went out; the fields are then what was sent.
	pub sent: bool,
	pub email_id: Option<String>,
	pub delivery_status: Option<String>,
	/// Why it can't be sent as configured.
	pub problem: Option<String>,
}

/// The event that started it; eventKey is null when the contact was enrolled directly.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnrollmentTrigger {
	pub event_key: Option<String>,
	#[schema(value_type = Object)]
	pub properties: Value,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct EnrollmentDetailResponse {
	pub enrollment: EnrollmentResponse,
	pub trigger: EnrollmentTrigger,
	/// The published version of the steps this run follows.
	pub graph: AutomationGraph,
	/// For each send_email step (by step ID): the email it sends this contact, or sent.
	pub emails: Map<String, Value>,
	pub steps: Vec<StepRunResponse>,
}

// ---- Metrics ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, Serialize, ToSchema)]
pub struct RunCounts {
	pub total: i64,
	pub active: i64,
	pub completed: i64,
	pub cancelled: i64,
	pub failed: i64,
}

impl RunCounts {
	pub fn set(&mut self, status: &str, count: i64) {
		let slot = match status {
			"active" => &mut self.active,
			"completed" => &mut self.completed,
			"cancelled" => &mut self.cancelled,
			"failed" => &mut self.failed,
			_ => return,
		};
		*slot = count;
		self.total += count;
	}
}

#[derive(Debug, Clone, Copy, Default, Serialize, ToSchema)]
pub struct EmailCounts {
	pub sent: i64,
	pub delivered: i64,
	pub opened: i64,
	pub clicked: i64,
	pub bounced: i64,
}

impl EmailCounts {
	/// The counter for an `email_event.type`, if it is one we report.
	pub fn slot(&mut self, event_type: &str) -> Option<&mut i64> {
		match event_type {
			"delivered" => Some(&mut self.delivered),
			"opened" => Some(&mut self.opened),
			"clicked" => Some(&mut self.clicked),
			"bounced" => Some(&mut self.bounced),
			_ => None,
		}
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunMetrics {
	#[serde(flatten)]
	pub counts: RunCounts,
	/// Average time to complete a run.
	pub average_duration_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StepMetrics {
	pub node_id: String,
	pub node_type: String,
	pub pending: i64,
	pub running: i64,
	pub completed: i64,
	pub skipped: i64,
	pub failed: i64,
	pub emails: EmailCounts,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DailyMetrics {
	pub date: String,
	#[serde(flatten)]
	pub counts: RunCounts,
	pub emails: EmailCounts,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MetricsResponse {
	pub runs: RunMetrics,
	pub emails: EmailCounts,
	/// What happened at each step, across every run.
	pub steps: Vec<StepMetrics>,
	/// Per day: runs started (by their current status) and what happened to this automation's emails.
	pub daily: Vec<DailyMetrics>,
}

// ---- Automation requests ----------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CreateStatus {
	Draft,
	Active,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum UpdateStatus {
	Active,
	Paused,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateAutomationBody {
	/// Automation name
	pub name: String,
	/// Optional description
	#[serde(default)]
	pub description: Option<String>,
	/// "draft" (default) or "active" to validate and start it right away.
	#[serde(default)]
	pub status: Option<CreateStatus>,
	/// The steps, with exactly one trigger. Can be left out to create an empty draft.
	#[serde(default)]
	pub steps: Option<Vec<StepInput>>,
	/// How the steps link together, by step key.
	#[serde(default)]
	pub connections: Option<Vec<ConnectionInput>>,
	#[serde(default)]
	pub reentry: Option<Reentry>,
}

/// `description`: absent (unchanged), `null` (cleared) or a string.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Patch<T> {
	#[default]
	Absent,
	Null,
	Value(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
	fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		Ok(match Option::<T>::deserialize(deserializer)? {
			Some(value) => Self::Value(value),
			None => Self::Null,
		})
	}
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateAutomationBody {
	/// Automation name
	#[serde(default)]
	pub name: Option<String>,
	/// Description, or null to clear it
	#[serde(default)]
	#[schema(value_type = Option<String>, nullable = true)]
	pub description: Patch<String>,
	/// Used by the dashboard editor. Send steps and connections instead.
	#[serde(default)]
	pub graph: Option<AutomationGraph>,
	/// Replaces all steps (send `connections` with it).
	#[serde(default)]
	pub steps: Option<Vec<StepInput>>,
	/// Replaces all connections (send `steps` with it).
	#[serde(default)]
	pub connections: Option<Vec<ConnectionInput>>,
	/// "active" validates and starts it; "paused" stops it.
	#[serde(default)]
	pub status: Option<UpdateStatus>,
	#[serde(default)]
	pub reentry: Option<Reentry>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnrollBody {
	/// Contact to enroll. Pass this or email.
	#[serde(default)]
	pub contact_id: Option<String>,
	/// Contact email. Creates the contact if it does not exist yet.
	#[serde(default)]
	pub email: Option<String>,
	/// Used when the contact is created from email
	#[serde(default)]
	pub first_name: Option<String>,
	/// Used when the contact is created from email
	#[serde(default)]
	pub last_name: Option<String>,
}

// ---- Custom events ----------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PropertyTypeName {
	String,
	Number,
	Boolean,
}

impl PropertyTypeName {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::String => "string",
			Self::Number => "number",
			Self::Boolean => "boolean",
		}
	}
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PropertyInput {
	/// Property key in the track payload
	pub name: String,
	/// Defaults to "string"
	#[serde(default)]
	pub property_type: Option<PropertyTypeName>,
	/// Tracking without it fails. Defaults to false.
	#[serde(default)]
	pub required: Option<bool>,
	/// Used when tracking leaves the property out
	#[serde(default)]
	pub default_value: Option<String>,
	#[serde(default)]
	pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateEventBody {
	/// Display name, e.g. User signed up
	pub name: String,
	/// What you pass when tracking. Made from the name if left out; "trigger." is added in front if missing.
	#[serde(default)]
	pub key: Option<String>,
	#[serde(default)]
	pub description: Option<String>,
	/// Properties the event can carry
	#[serde(default)]
	pub properties: Option<Vec<PropertyInput>>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateEventBody {
	/// Display name
	#[serde(default)]
	pub name: Option<String>,
	/// Description, or null to clear it
	#[serde(default)]
	#[schema(value_type = Option<String>, nullable = true)]
	pub description: Patch<String>,
	/// Replaces every property
	#[serde(default)]
	pub properties: Option<Vec<PropertyInput>>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrackBody {
	/// The event key, e.g. user.signed_up. The "trigger." prefix is optional.
	pub event: String,
	/// Contact the event happened to. Pass this or email.
	#[serde(default)]
	pub contact_id: Option<String>,
	/// Contact email. Creates the contact if it does not exist yet.
	#[serde(default)]
	pub email: Option<String>,
	/// Used when the contact is created from email
	#[serde(default)]
	pub first_name: Option<String>,
	/// Used when the contact is created from email
	#[serde(default)]
	pub last_name: Option<String>,
	/// Values for the event's properties. Conditions read them as trigger.<name>.
	#[serde(default)]
	#[schema(value_type = Option<Object>)]
	pub properties: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PropertyResponse {
	pub id: String,
	pub name: String,
	#[schema(value_type = PropertyTypeName)]
	pub property_type: String,
	pub required: bool,
	pub default_value: Option<String>,
	pub description: Option<String>,
	pub created_at: String,
	pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventResponse {
	pub id: String,
	pub organization_id: String,
	pub name: String,
	pub key: String,
	pub description: Option<String>,
	pub properties: Vec<PropertyResponse>,
	pub created_at: String,
	pub updated_at: String,
}

impl EventResponse {
	/// `mapCustomEvent`: properties sorted by name.
	pub fn new(row: &CustomEventRow, properties: &[PropertyRow]) -> Self {
		let mut properties: Vec<&PropertyRow> = properties.iter().collect();
		// `localeCompare` on ASCII-ish names; ties keep their order.
		properties.sort_by(|a, b| locale_compare(&a.name, &b.name));
		Self {
			id: row.id.clone(),
			organization_id: row.organization_id.clone(),
			name: row.name.clone(),
			key: row.key.clone(),
			description: row.description.clone(),
			properties: properties
				.into_iter()
				.map(|p| PropertyResponse {
					id: p.id.clone(),
					name: p.name.clone(),
					property_type: p.property_type.clone(),
					required: p.required,
					default_value: p.default_value.clone(),
					description: p.description.clone(),
					created_at: iso(p.created_at),
					updated_at: iso(p.updated_at),
				})
				.collect(),
			created_at: iso(row.created_at),
			updated_at: iso(row.updated_at),
		}
	}
}

/// `localeCompare` (ICU root collation) for property names
/// (`^[a-zA-Z][a-zA-Z0-9_]*$`): `_` before digits before letters, letters
/// case-insensitively, then lowercase before uppercase.
pub fn locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
	fn rank(c: char) -> u32 {
		match c {
			'_' => 0,
			'0'..='9' => 1 + (c as u32 - '0' as u32),
			c if c.is_ascii_alphabetic() => 20 + (c.to_ascii_lowercase() as u32 - 'a' as u32),
			c => 100 + c as u32,
		}
	}
	let primary = a.chars().map(rank).cmp(b.chars().map(rank));
	primary.then_with(|| {
		// Tertiary: lowercase sorts first.
		let case = |s: &str| {
			s.chars()
				.map(|c| c.is_ascii_uppercase())
				.collect::<Vec<_>>()
		};
		case(a).cmp(&case(b))
	})
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct EventListResponse {
	pub events: Vec<EventResponse>,
	pub total: i64,
	pub page: i64,
	pub limit: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrackResponse {
	pub success: bool,
	pub event_id: String,
	pub event_key: String,
	pub contact_id: String,
	pub contact_created: bool,
	/// How many automations this started
	pub enrollments: u64,
	#[schema(value_type = Object)]
	pub properties: Map<String, Value>,
}

// ---- Query parameters (OpenAPI only; parsing is in validate.rs) ---------------

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation only
pub struct ListQueryDoc {
	/// Page number
	#[param(minimum = 1, default = 1)]
	pub page: Option<i64>,
	/// Items per page
	#[param(minimum = 1, maximum = 100, default = 50)]
	pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation only
pub struct EnrollmentListQueryDoc {
	/// Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination.
	#[param(max_length = 512)]
	pub cursor: Option<String>,
	/// Page number
	#[param(minimum = 1, default = 1)]
	pub page: Option<i64>,
	/// Enrollments per page
	#[param(minimum = 1, maximum = 100, default = 50)]
	pub limit: Option<i64>,
	/// Only enrollments with this status
	#[param(value_type = Option<EnrollmentStatusDoc>)]
	pub status: Option<String>,
	/// Only enrollments that started at or after this time
	#[param(format = DateTime)]
	pub since: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation only
pub struct MetricsQueryDoc {
	/// How many days the daily breakdown covers
	#[param(minimum = 1, maximum = 90, default = 30)]
	pub days: Option<i64>,
}
