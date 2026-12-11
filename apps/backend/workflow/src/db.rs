//! Every SQL query the HTTP routes run (the engine's are in `engine/store.rs`).
//!
//! Every statement names the organization in its `WHERE`, including updates
//! of a row the handler already loaded. Timestamps are written as UTC wall
//! time with millisecond precision, like a JS `Date`.

use chrono::{NaiveDateTime, Utc};
use reloop_service::pagination::CursorPosition;
use serde_json::Value;
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::models::{
	AutomationRow, ContactRow, CustomEventRow, EnrollmentRow, PropertyRow, StepRunRow,
};

/// Now, as a JS `Date` would store it (UTC, milliseconds).
pub fn now() -> NaiveDateTime {
	to_millis(Utc::now().naive_utc())
}

pub fn to_millis(at: NaiveDateTime) -> NaiveDateTime {
	use chrono::SubsecRound;
	at.trunc_subsecs(3)
}

pub fn new_id(prefix: &str) -> String {
	format!("{prefix}{}", cuid2::create_id())
}

/// `23505`: a unique constraint refused the write.
pub fn is_unique_violation(error: &sqlx::Error) -> bool {
	matches!(error, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

// ---- Automations --------------------------------------------------------------

const AUTOMATION_COLUMNS: &str = "id, organization_id, name, description, status::text AS status, \
	trigger_event, graph, active_version_id, reentry::text AS reentry, created_at, updated_at";

/// A live automation of the organization.
pub async fn find_automation(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<AutomationRow>> {
	sqlx::query_as(&format!(
		"SELECT {AUTOMATION_COLUMNS} FROM automation \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL"
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

pub async fn automation_exists(db: &PgPool, id: &str, organization_id: &str) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM automation \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL)",
	)
	.bind(id)
	.bind(organization_id)
	.fetch_one(db)
	.await
}

pub async fn list_automations(
	db: &PgPool,
	organization_id: &str,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<AutomationRow>> {
	sqlx::query_as(&format!(
		"SELECT {AUTOMATION_COLUMNS} FROM automation \
		 WHERE organization_id = $1 AND deleted_at IS NULL \
		 ORDER BY updated_at DESC, id DESC LIMIT $2 OFFSET $3"
	))
	.bind(organization_id)
	.bind(limit)
	.bind(offset)
	.fetch_all(db)
	.await
}

pub async fn count_automations(db: &PgPool, organization_id: &str) -> sqlx::Result<i64> {
	sqlx::query_scalar(
		"SELECT count(*) FROM automation WHERE organization_id = $1 AND deleted_at IS NULL",
	)
	.bind(organization_id)
	.fetch_one(db)
	.await
}

pub struct NewAutomation<'a> {
	pub organization_id: &'a str,
	pub user_id: &'a str,
	pub name: &'a str,
	pub description: Option<&'a str>,
	pub graph: &'a Value,
	pub trigger_event: Option<&'a str>,
	pub reentry: &'a str,
}

/// A draft.
pub async fn insert_automation(db: &PgPool, new: NewAutomation<'_>) -> sqlx::Result<AutomationRow> {
	let now = now();
	sqlx::query_as(&format!(
		"INSERT INTO automation (id, organization_id, user_id, name, description, status, graph, \
		   trigger_event, reentry, created_at, updated_at) \
		 VALUES ($1, $2, $3, $4, $5, 'draft', $6, $7, $8::automation_reentry, $9, $9) \
		 RETURNING {AUTOMATION_COLUMNS}"
	))
	.bind(new_id("auto_"))
	.bind(new.organization_id)
	.bind(new.user_id)
	.bind(new.name)
	.bind(new.description)
	.bind(new.graph)
	.bind(new.trigger_event)
	.bind(new.reentry)
	.bind(now)
	.fetch_one(db)
	.await
}

/// Removes a draft that failed to start (create with `status: "active"`).
pub async fn discard_automation(db: &PgPool, id: &str, organization_id: &str) -> sqlx::Result<()> {
	sqlx::query(
		"DELETE FROM automation WHERE id = $1 AND organization_id = $2 AND status = 'draft'",
	)
	.bind(id)
	.bind(organization_id)
	.execute(db)
	.await
	.map(drop)
}

/// The fields a PATCH changes; `None` leaves a column as it is.
#[derive(Default)]
pub struct AutomationPatch<'a> {
	pub name: Option<&'a str>,
	/// `Some(None)` clears it.
	pub description: Option<Option<&'a str>>,
	pub reentry: Option<&'a str>,
	pub graph: Option<&'a Value>,
	pub trigger_event: Option<&'a str>,
}

pub async fn update_automation(
	db: &PgPool,
	id: &str,
	organization_id: &str,
	patch: &AutomationPatch<'_>,
) -> sqlx::Result<Option<AutomationRow>> {
	let mut qb: QueryBuilder<Postgres> = QueryBuilder::new("UPDATE automation SET updated_at = ");
	qb.push_bind(now());
	if let Some(name) = patch.name {
		qb.push(", name = ").push_bind(name);
	}
	if let Some(description) = patch.description {
		qb.push(", description = ").push_bind(description);
	}
	if let Some(reentry) = patch.reentry {
		qb.push(", reentry = ")
			.push_bind(reentry)
			.push("::automation_reentry");
	}
	if let Some(graph) = patch.graph {
		qb.push(", graph = ").push_bind(graph);
	}
	if let Some(trigger_event) = patch.trigger_event {
		qb.push(", trigger_event = ").push_bind(trigger_event);
	}
	qb.push(" WHERE id = ")
		.push_bind(id)
		.push(" AND organization_id = ")
		.push_bind(organization_id)
		.push(" AND deleted_at IS NULL RETURNING ")
		.push(AUTOMATION_COLUMNS);
	qb.build_query_as().fetch_optional(db).await
}

pub async fn pause_automation(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<AutomationRow>> {
	sqlx::query_as(&format!(
		"UPDATE automation SET status = 'paused', updated_at = $3 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL \
		 RETURNING {AUTOMATION_COLUMNS}"
	))
	.bind(id)
	.bind(organization_id)
	.bind(now())
	.fetch_optional(db)
	.await
}

/// Soft delete (and pause, so queued steps cancel their runs). `false` when
/// it was already gone.
pub async fn delete_automation(db: &PgPool, id: &str, organization_id: &str) -> sqlx::Result<bool> {
	let now = now();
	let done = sqlx::query(
		"UPDATE automation SET deleted_at = $3, status = 'paused', updated_at = $3 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL",
	)
	.bind(id)
	.bind(organization_id)
	.bind(now)
	.execute(db)
	.await?;
	Ok(done.rows_affected() > 0)
}

pub enum Activation {
	Activated(Box<AutomationRow>),
	/// The automation is gone.
	NotFound,
	/// Its graph changed after it was validated (a PATCH in between).
	GraphChanged,
}

/// Publishes `graph` as the next version and makes it active, in one
/// transaction with the automation row locked, so concurrent activations
/// get consecutive versions instead of a unique-violation 500. Refuses when
/// the stored graph is no longer the one that was validated.
pub async fn activate_automation(
	db: &PgPool,
	id: &str,
	organization_id: &str,
	user_id: &str,
	graph: &Value,
	trigger_event: &str,
) -> sqlx::Result<Activation> {
	let mut tx = db.begin().await?;
	let current: Option<(Value,)> = sqlx::query_as(
		"SELECT graph FROM automation \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL FOR UPDATE",
	)
	.bind(id)
	.bind(organization_id)
	.fetch_optional(&mut *tx)
	.await?;
	let Some((current,)) = current else {
		return Ok(Activation::NotFound);
	};
	if &current != graph {
		return Ok(Activation::GraphChanged);
	}
	let now = now();
	let version_id = new_id("autov_");
	sqlx::query(
		"INSERT INTO automation_version (id, automation_id, version, trigger_event, graph, \
		   created_by_user_id, created_at) \
		 SELECT $1, $2, COALESCE(max(version), 0) + 1, $3, $4, $5, $6 \
		 FROM automation_version WHERE automation_id = $2",
	)
	.bind(&version_id)
	.bind(id)
	.bind(trigger_event)
	.bind(graph)
	.bind(user_id)
	.bind(now)
	.execute(&mut *tx)
	.await?;
	let row: AutomationRow = sqlx::query_as(&format!(
		"UPDATE automation SET status = 'active', trigger_event = $3, active_version_id = $4, \
		   updated_at = $5 \
		 WHERE id = $1 AND organization_id = $2 RETURNING {AUTOMATION_COLUMNS}"
	))
	.bind(id)
	.bind(organization_id)
	.bind(trigger_event)
	.bind(&version_id)
	.bind(now)
	.fetch_one(&mut *tx)
	.await?;
	tx.commit().await?;
	Ok(Activation::Activated(Box::new(row)))
}

/// A live custom event of the organization with this key exists.
pub async fn custom_event_exists(
	db: &PgPool,
	organization_id: &str,
	key: &str,
) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM custom_event \
		 WHERE organization_id = $1 AND key = $2 AND deleted_at IS NULL)",
	)
	.bind(organization_id)
	.bind(key)
	.fetch_one(db)
	.await
}

// ---- Enrollments --------------------------------------------------------------

const ENROLLMENT_COLUMNS: &str = "e.id, e.automation_id, e.version_id, e.contact_id, e.status::text AS status, \
	e.current_node_id, e.context, e.enrolled_at, e.completed_at, e.cancelled_at, \
	e.replaced_by_enrollment_id, e.updated_at, \
	c.email AS contact_email, c.first_name AS contact_first_name, c.last_name AS contact_last_name";

pub struct EnrollmentFilter<'a> {
	pub organization_id: &'a str,
	pub automation_id: &'a str,
	pub status: Option<&'a str>,
	pub since: Option<NaiveDateTime>,
}

fn push_enrollment_filter<'a>(
	qb: &mut QueryBuilder<'a, Postgres>,
	filter: &'a EnrollmentFilter<'a>,
) {
	qb.push(" WHERE e.organization_id = ")
		.push_bind(filter.organization_id)
		.push(" AND e.automation_id = ")
		.push_bind(filter.automation_id);
	if let Some(status) = filter.status {
		qb.push(" AND e.status = ")
			.push_bind(status)
			.push("::automation_enrollment_status");
	}
	if let Some(since) = filter.since {
		qb.push(" AND e.enrolled_at >= ").push_bind(since);
	}
}

/// Newest first by `(enrolled_at ms, id)`, after `cursor` when given.
pub async fn list_enrollments<'a>(
	db: &PgPool,
	filter: &'a EnrollmentFilter<'a>,
	cursor: Option<&'a CursorPosition>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<EnrollmentRow>> {
	let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(format!(
		"SELECT {ENROLLMENT_COLUMNS} FROM automation_enrollment e \
		 LEFT JOIN contact c ON c.id = e.contact_id"
	));
	push_enrollment_filter(&mut qb, filter);
	if let Some(cursor) = cursor {
		qb.push(" AND (date_trunc('milliseconds', e.enrolled_at), e.id) < (")
			.push_bind(cursor.created_at)
			.push(", ")
			.push_bind(&cursor.id)
			.push(")");
	}
	qb.push(" ORDER BY date_trunc('milliseconds', e.enrolled_at) DESC, e.id DESC LIMIT ")
		.push_bind(limit)
		.push(" OFFSET ")
		.push_bind(offset);
	qb.build_query_as().fetch_all(db).await
}

pub async fn count_enrollments<'a>(
	db: &PgPool,
	filter: &'a EnrollmentFilter<'a>,
) -> sqlx::Result<i64> {
	let mut qb: QueryBuilder<Postgres> =
		QueryBuilder::new("SELECT count(*) FROM automation_enrollment e");
	push_enrollment_filter(&mut qb, filter);
	qb.build_query_scalar().fetch_one(db).await
}

pub async fn find_enrollment(
	db: &PgPool,
	id: &str,
	automation_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<EnrollmentRow>> {
	sqlx::query_as(&format!(
		"SELECT {ENROLLMENT_COLUMNS} FROM automation_enrollment e \
		 LEFT JOIN contact c ON c.id = e.contact_id \
		 WHERE e.id = $1 AND e.automation_id = $2 AND e.organization_id = $3"
	))
	.bind(id)
	.bind(automation_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Step runs of one enrollment, oldest first.
pub async fn step_runs(
	db: &PgPool,
	enrollment_id: &str,
	organization_id: &str,
) -> sqlx::Result<Vec<StepRunRow>> {
	sqlx::query_as(
		"SELECT id, node_id, node_type, status::text AS status, scheduled_for, started_at, \
		   finished_at, email_log_id, error, created_at \
		 FROM automation_step_run WHERE enrollment_id = $1 AND organization_id = $2 \
		 ORDER BY date_trunc('milliseconds', created_at), id",
	)
	.bind(enrollment_id)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// The graph of an automation version that belongs to `automation_id`.
pub async fn version_graph(
	db: &PgPool,
	version_id: &str,
	automation_id: &str,
) -> sqlx::Result<Option<Value>> {
	sqlx::query_scalar("SELECT graph FROM automation_version WHERE id = $1 AND automation_id = $2")
		.bind(version_id)
		.bind(automation_id)
		.fetch_optional(db)
		.await
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SentEmail {
	pub id: String,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Value,
	pub subject: String,
	pub html_body: Option<String>,
	pub status: String,
}

/// The organization's `email_log` rows among `ids` (the org filter matters:
/// the ids come from step rows, not from the caller).
pub async fn sent_emails(
	db: &PgPool,
	ids: &[String],
	organization_id: &str,
) -> sqlx::Result<Vec<SentEmail>> {
	if ids.is_empty() {
		return Ok(Vec::new());
	}
	sqlx::query_as(
		"SELECT id, from_email, from_name, to_emails, subject, html_body, status::text AS status \
		 FROM email_log WHERE id = ANY($1) AND organization_id = $2",
	)
	.bind(ids)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

// ---- Metrics ---------------------------------------------------------------

/// `(key, count)` rows; `key2` where a query groups by two columns.
#[derive(Debug, sqlx::FromRow)]
pub struct Count {
	pub key: String,
	pub key2: Option<String>,
	pub total: i64,
}

#[derive(Debug, sqlx::FromRow)]
pub struct StepCount {
	pub node_id: String,
	pub node_type: String,
	pub status: String,
	pub total: i64,
}

pub struct MetricsRows {
	pub by_status: Vec<Count>,
	pub average_ms: Option<f64>,
	pub by_step: Vec<StepCount>,
	/// key = node id, key2 = event type.
	pub emails_by_step: Vec<Count>,
	/// key = node id.
	pub sent_by_step: Vec<Count>,
	/// key = date, key2 = status.
	pub by_day: Vec<Count>,
	/// key = date.
	pub sent_by_day: Vec<Count>,
	/// key = date, key2 = event type.
	pub events_by_day: Vec<Count>,
}

/// The eight aggregates of `getMetricsController`, run concurrently.
pub async fn metrics(
	db: &PgPool,
	organization_id: &str,
	automation_id: &str,
	since: NaiveDateTime,
) -> sqlx::Result<MetricsRows> {
	const OF_AUTOMATION: &str = "e.organization_id = $1 AND e.automation_id = $2";
	let by_status = sqlx::query_as::<_, Count>(
		"SELECT e.status::text AS key, NULL::text AS key2, count(*) AS total \
		 FROM automation_enrollment e WHERE e.organization_id = $1 AND e.automation_id = $2 \
		 GROUP BY e.status",
	)
	.bind(organization_id)
	.bind(automation_id)
	.fetch_all(db);
	let average = sqlx::query_scalar::<_, Option<f64>>(
		"SELECT (avg(extract(epoch from (e.completed_at - e.enrolled_at)) * 1000))::float8 \
		 FROM automation_enrollment e \
		 WHERE e.organization_id = $1 AND e.automation_id = $2 AND e.status = 'completed'",
	)
	.bind(organization_id)
	.bind(automation_id)
	.fetch_one(db);
	let by_step_sql = format!(
		"SELECT s.node_id, s.node_type, s.status::text AS status, count(*) AS total \
		 FROM automation_step_run s JOIN automation_enrollment e ON s.enrollment_id = e.id \
		 WHERE {OF_AUTOMATION} GROUP BY s.node_id, s.node_type, s.status"
	);
	let by_step = sqlx::query_as::<_, StepCount>(&by_step_sql)
		.bind(organization_id)
		.bind(automation_id)
		.fetch_all(db);
	let emails_by_step_sql = format!(
		"SELECT s.node_id AS key, ev.type::text AS key2, count(DISTINCT ev.email_log_id) AS total \
		 FROM automation_step_run s JOIN automation_enrollment e ON s.enrollment_id = e.id \
		 JOIN email_event ev ON ev.email_log_id = s.email_log_id \
		 WHERE {OF_AUTOMATION} GROUP BY s.node_id, ev.type"
	);
	let emails_by_step = sqlx::query_as::<_, Count>(&emails_by_step_sql)
		.bind(organization_id)
		.bind(automation_id)
		.fetch_all(db);
	let sent_by_step_sql = format!(
		"SELECT s.node_id AS key, NULL::text AS key2, count(*) AS total \
		 FROM automation_step_run s JOIN automation_enrollment e ON s.enrollment_id = e.id \
		 WHERE {OF_AUTOMATION} AND s.email_log_id IS NOT NULL GROUP BY s.node_id"
	);
	let sent_by_step = sqlx::query_as::<_, Count>(&sent_by_step_sql)
		.bind(organization_id)
		.bind(automation_id)
		.fetch_all(db);
	let by_day_sql = format!(
		"SELECT to_char(date_trunc('day', e.enrolled_at), 'YYYY-MM-DD') AS key, \
		   e.status::text AS key2, count(*) AS total \
		 FROM automation_enrollment e WHERE {OF_AUTOMATION} AND e.enrolled_at >= $3 \
		 GROUP BY 1, e.status"
	);
	let by_day = sqlx::query_as::<_, Count>(&by_day_sql)
		.bind(organization_id)
		.bind(automation_id)
		.bind(since)
		.fetch_all(db);
	let sent_by_day_sql = format!(
		"SELECT to_char(date_trunc('day', s.finished_at), 'YYYY-MM-DD') AS key, \
		   NULL::text AS key2, count(*) AS total \
		 FROM automation_step_run s JOIN automation_enrollment e ON s.enrollment_id = e.id \
		 WHERE {OF_AUTOMATION} AND s.email_log_id IS NOT NULL AND s.finished_at >= $3 \
		 GROUP BY 1"
	);
	let sent_by_day = sqlx::query_as::<_, Count>(&sent_by_day_sql)
		.bind(organization_id)
		.bind(automation_id)
		.bind(since)
		.fetch_all(db);
	let events_by_day_sql = format!(
		"SELECT to_char(date_trunc('day', ev.created_at), 'YYYY-MM-DD') AS key, \
		   ev.type::text AS key2, count(DISTINCT ev.email_log_id) AS total \
		 FROM automation_step_run s JOIN automation_enrollment e ON s.enrollment_id = e.id \
		 JOIN email_event ev ON ev.email_log_id = s.email_log_id \
		 WHERE {OF_AUTOMATION} AND ev.created_at >= $3 GROUP BY 1, ev.type"
	);
	let events_by_day = sqlx::query_as::<_, Count>(&events_by_day_sql)
		.bind(organization_id)
		.bind(automation_id)
		.bind(since)
		.fetch_all(db);

	let (
		by_status,
		average_ms,
		by_step,
		emails_by_step,
		sent_by_step,
		by_day,
		sent_by_day,
		events_by_day,
	) = tokio::try_join!(
		by_status,
		average,
		by_step,
		emails_by_step,
		sent_by_step,
		by_day,
		sent_by_day,
		events_by_day,
	)?;
	Ok(MetricsRows {
		by_status,
		average_ms,
		by_step,
		emails_by_step,
		sent_by_step,
		by_day,
		sent_by_day,
		events_by_day,
	})
}

// ---- Custom events ----------------------------------------------------------

const EVENT_COLUMNS: &str = "id, organization_id, name, key, description, created_at, updated_at";
const PROPERTY_COLUMNS: &str = "id, event_id, name, property_type::text AS property_type, required, \
	default_value, description, created_at, updated_at";

pub async fn find_event(
	db: &PgPool,
	organization_id: &str,
	id: &str,
) -> sqlx::Result<Option<CustomEventRow>> {
	sqlx::query_as(&format!(
		"SELECT {EVENT_COLUMNS} FROM custom_event \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL"
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

pub async fn find_event_by_key(
	db: &PgPool,
	organization_id: &str,
	key: &str,
) -> sqlx::Result<Option<CustomEventRow>> {
	sqlx::query_as(&format!(
		"SELECT {EVENT_COLUMNS} FROM custom_event \
		 WHERE key = $1 AND organization_id = $2 AND deleted_at IS NULL"
	))
	.bind(key)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// By id or by key; an id match wins.
pub async fn find_event_by_id_or_key(
	db: &PgPool,
	organization_id: &str,
	id: &str,
	key: &str,
) -> sqlx::Result<Option<CustomEventRow>> {
	sqlx::query_as(&format!(
		"SELECT {EVENT_COLUMNS} FROM custom_event \
		 WHERE organization_id = $1 AND deleted_at IS NULL AND (id = $2 OR key = $3) \
		 ORDER BY (id = $2) DESC LIMIT 1"
	))
	.bind(organization_id)
	.bind(id)
	.bind(key)
	.fetch_optional(db)
	.await
}

pub async fn list_events(
	db: &PgPool,
	organization_id: &str,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<CustomEventRow>> {
	sqlx::query_as(&format!(
		"SELECT {EVENT_COLUMNS} FROM custom_event \
		 WHERE organization_id = $1 AND deleted_at IS NULL \
		 ORDER BY updated_at DESC, id DESC LIMIT $2 OFFSET $3"
	))
	.bind(organization_id)
	.bind(limit)
	.bind(offset)
	.fetch_all(db)
	.await
}

pub async fn count_events(db: &PgPool, organization_id: &str) -> sqlx::Result<i64> {
	sqlx::query_scalar(
		"SELECT count(*) FROM custom_event WHERE organization_id = $1 AND deleted_at IS NULL",
	)
	.bind(organization_id)
	.fetch_one(db)
	.await
}

/// Properties of the organization's events among `event_ids`.
pub async fn properties_for(
	db: &PgPool,
	organization_id: &str,
	event_ids: &[String],
) -> sqlx::Result<Vec<PropertyRow>> {
	if event_ids.is_empty() {
		return Ok(Vec::new());
	}
	sqlx::query_as(&format!(
		"SELECT {PROPERTY_COLUMNS} FROM custom_event_property \
		 WHERE event_id = ANY($1) AND organization_id = $2"
	))
	.bind(event_ids)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// A property to write, already deduplicated.
pub struct NewProperty<'a> {
	pub name: &'a str,
	pub property_type: &'a str,
	pub required: bool,
	pub default_value: Option<&'a str>,
	pub description: Option<&'a str>,
}

async fn insert_properties(
	tx: &mut sqlx::Transaction<'_, Postgres>,
	event_id: &str,
	organization_id: &str,
	properties: &[NewProperty<'_>],
	now: NaiveDateTime,
) -> sqlx::Result<Vec<PropertyRow>> {
	if properties.is_empty() {
		return Ok(Vec::new());
	}
	let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
		"INSERT INTO custom_event_property (id, event_id, organization_id, name, property_type, \
		   required, default_value, description, created_at, updated_at) ",
	);
	qb.push_values(properties, |mut row, p| {
		row.push_bind(new_id("evtp_"))
			.push_bind(event_id)
			.push_bind(organization_id)
			.push_bind(p.name)
			.push_bind(p.property_type)
			.push_unseparated("::custom_event_property_type")
			.push_bind(p.required)
			.push_bind(p.default_value)
			.push_bind(p.description)
			.push_bind(now)
			.push_bind(now);
	});
	qb.push(" RETURNING ").push(PROPERTY_COLUMNS);
	qb.build_query_as().fetch_all(&mut **tx).await
}

pub struct NewEvent<'a> {
	pub organization_id: &'a str,
	pub user_id: &'a str,
	pub name: &'a str,
	pub key: &'a str,
	pub description: Option<&'a str>,
}

/// The event and its properties, in one transaction.
pub async fn insert_event(
	db: &PgPool,
	new: NewEvent<'_>,
	properties: &[NewProperty<'_>],
) -> sqlx::Result<(CustomEventRow, Vec<PropertyRow>)> {
	let now = now();
	let mut tx = db.begin().await?;
	let row: CustomEventRow = sqlx::query_as(&format!(
		"INSERT INTO custom_event (id, organization_id, user_id, name, key, description, \
		   created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $7) \
		 RETURNING {EVENT_COLUMNS}"
	))
	.bind(new_id("evt_"))
	.bind(new.organization_id)
	.bind(new.user_id)
	.bind(new.name)
	.bind(new.key)
	.bind(new.description)
	.bind(now)
	.fetch_one(&mut *tx)
	.await?;
	let properties =
		insert_properties(&mut tx, &row.id, new.organization_id, properties, now).await?;
	tx.commit().await?;
	Ok((row, properties))
}

/// Name / description changes and, when `properties` is `Some`, a full
/// replace of the property schema, in one transaction. `None` when the
/// event is gone.
pub async fn update_event(
	db: &PgPool,
	id: &str,
	organization_id: &str,
	name: Option<&str>,
	description: Option<Option<&str>>,
	properties: Option<&[NewProperty<'_>]>,
) -> sqlx::Result<Option<(CustomEventRow, Vec<PropertyRow>)>> {
	let now = now();
	let mut tx = db.begin().await?;
	let mut qb: QueryBuilder<Postgres> = QueryBuilder::new("UPDATE custom_event SET updated_at = ");
	qb.push_bind(now);
	if let Some(name) = name {
		qb.push(", name = ").push_bind(name);
	}
	if let Some(description) = description {
		qb.push(", description = ").push_bind(description);
	}
	qb.push(" WHERE id = ")
		.push_bind(id)
		.push(" AND organization_id = ")
		.push_bind(organization_id)
		.push(" AND deleted_at IS NULL RETURNING ")
		.push(EVENT_COLUMNS);
	let Some(row): Option<CustomEventRow> = qb.build_query_as().fetch_optional(&mut *tx).await?
	else {
		return Ok(None);
	};
	let properties = match properties {
		Some(properties) => {
			sqlx::query(
				"DELETE FROM custom_event_property WHERE event_id = $1 AND organization_id = $2",
			)
			.bind(id)
			.bind(organization_id)
			.execute(&mut *tx)
			.await?;
			insert_properties(&mut tx, id, organization_id, properties, now).await?
		}
		None => {
			sqlx::query_as(&format!(
				"SELECT {PROPERTY_COLUMNS} FROM custom_event_property \
				 WHERE event_id = $1 AND organization_id = $2"
			))
			.bind(id)
			.bind(organization_id)
			.fetch_all(&mut *tx)
			.await?
		}
	};
	tx.commit().await?;
	Ok(Some((row, properties)))
}

/// Soft delete. `false` when it was already gone.
pub async fn delete_event(db: &PgPool, id: &str, organization_id: &str) -> sqlx::Result<bool> {
	let now = now();
	let done = sqlx::query(
		"UPDATE custom_event SET deleted_at = $3, updated_at = $3 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL",
	)
	.bind(id)
	.bind(organization_id)
	.bind(now)
	.execute(db)
	.await?;
	Ok(done.rows_affected() > 0)
}

// ---- Contacts ----------------------------------------------------------------

const CONTACT_COLUMNS: &str = "id, organization_id, email, status::text AS status, first_name, last_name, \
	suppression_reason::text AS suppression_reason, deleted_at";

pub async fn find_live_contact(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<ContactRow>> {
	sqlx::query_as(&format!(
		"SELECT {CONTACT_COLUMNS} FROM contact \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL"
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Live or soft-deleted.
pub async fn find_contact_by_email(
	db: &PgPool,
	email: &str,
	organization_id: &str,
) -> sqlx::Result<Option<ContactRow>> {
	sqlx::query_as(&format!(
		"SELECT {CONTACT_COLUMNS} FROM contact WHERE email = $1 AND organization_id = $2"
	))
	.bind(email)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Brings back a soft-deleted contact. `None` when it was restored (or
/// changed) meanwhile.
pub async fn restore_contact(
	db: &PgPool,
	id: &str,
	organization_id: &str,
	first_name: Option<&str>,
	last_name: Option<&str>,
) -> sqlx::Result<Option<ContactRow>> {
	sqlx::query_as(&format!(
		"UPDATE contact SET deleted_at = NULL, first_name = COALESCE($3, first_name), \
		   last_name = COALESCE($4, last_name), updated_at = $5 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NOT NULL \
		 RETURNING {CONTACT_COLUMNS}"
	))
	.bind(id)
	.bind(organization_id)
	.bind(first_name)
	.bind(last_name)
	.bind(now())
	.fetch_optional(db)
	.await
}

/// A new subscribed contact; `None` when one with this email appeared
/// meanwhile (`contact_unique_org_email`).
pub async fn insert_contact(
	db: &PgPool,
	organization_id: &str,
	user_id: &str,
	email: &str,
	first_name: Option<&str>,
	last_name: Option<&str>,
) -> sqlx::Result<Option<ContactRow>> {
	let now = now();
	sqlx::query_as(&format!(
		"INSERT INTO contact (id, email, first_name, last_name, status, organization_id, user_id, \
		   created_at, updated_at) \
		 VALUES ($1, $2, $3, $4, 'subscribed', $5, $6, $7, $7) \
		 ON CONFLICT (email, organization_id) DO NOTHING RETURNING {CONTACT_COLUMNS}"
	))
	.bind(new_id("con_"))
	.bind(email)
	.bind(first_name)
	.bind(last_name)
	.bind(organization_id)
	.bind(user_id)
	.bind(now)
	.fetch_optional(db)
	.await
}
