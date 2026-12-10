//! The SQL behind the HTTP routes (the ingestion side keeps its SQL next to
//! its logic in `ingest/`). Each query has the TypeScript (drizzle) query's
//! filters, grouping and order, so the same indexes serve it. Every read is
//! scoped to the caller's organization, and every list is capped.

use reloop_service::pagination::CursorPosition;
use serde_json::Value;
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::{
	engagement::{TOP_N, TimeZone},
	engagement_score::EngagementInputs,
	js::now_ms,
	models::{
		ActivityLogRow, ContactEmailRow, EmailEventBrief, EmailEventRow, EmailLogListRow,
		EmailLogRow, EmailStatsRow, EngagementBucket, EngagementTotals, LiveEmailLogRow,
	},
	scope::{EmailScope, sender_address_sql},
	validate::{
		ContactActivityQuery, EmailStatsQuery, EmailStatusFilter, EngagementQuery,
		ListEmailLogsQuery, ListLogsQuery, StatusFilter,
	},
};

/// Keyset order over `(created_at, id)`, compared at millisecond precision
/// like `cursorOrderBy` (cursors carry a JavaScript `Date`).
const CURSOR_ORDER: &str = " ORDER BY date_trunc('milliseconds', created_at) DESC, id DESC";

const ACTIVITY_LOG_COLUMNS: &str = "id, event, level, trace_id, metadata, \
	request_details, request_body, status_code, created_at, actor_type, actor_id, resource_type, \
	resource_id, service, action, ip_address, user_agent, environment";

/// `ILIKE` with this pattern matches values containing `term` literally:
/// `%`, `_` and `\` in the term are escaped, so a search for `100%` or
/// `a_b` is not a wildcard. Use it as `col ILIKE <pattern>` + [`ESCAPE`].
fn contains_pattern(term: &str) -> String {
	let mut pattern = String::with_capacity(term.len() + 2);
	pattern.push('%');
	for c in term.chars() {
		if matches!(c, '%' | '_' | '\\') {
			pattern.push('\\');
		}
		pattern.push(c);
	}
	pattern.push('%');
	pattern
}

/// The escape clause for [`contains_pattern`].
const ESCAPE: &str = " ESCAPE '\\'";

// ─── activity_log ──────────────────────────────────────────────────────

/// `WHERE` for `GET /v1/list`, starting with the organization.
pub fn push_log_filters<'a>(
	qb: &mut QueryBuilder<'a, Postgres>,
	organization_id: &'a str,
	q: &'a ListLogsQuery,
) {
	qb.push(" WHERE organization_id = ")
		.push_bind(organization_id);
	if let Some(level) = &q.level {
		qb.push(" AND level = ").push_bind(level);
	}
	if !q.status_codes.is_empty() {
		qb.push(" AND (");
		for (index, status) in q.status_codes.iter().enumerate() {
			if index > 0 {
				qb.push(" OR ");
			}
			match status {
				StatusFilter::Successes => qb.push("(status_code >= 200 AND status_code < 400)"),
				StatusFilter::Errors => qb.push("status_code >= 400"),
				StatusFilter::Exact(code) => qb.push("status_code = ").push_bind(*code),
			};
		}
		qb.push(")");
	}
	if let Some(event) = &q.event {
		qb.push(" AND event ILIKE ")
			.push_bind(contains_pattern(event))
			.push(ESCAPE);
	}
	if let Some(search) = &q.search {
		// `search` is length-capped (`LOG_SEARCH_MAX_LENGTH`): the metadata
		// scan is unindexed.
		let pattern = contains_pattern(search);
		qb.push(" AND (event ILIKE ")
			.push_bind(pattern.clone())
			.push(ESCAPE)
			.push(" OR metadata::text ILIKE ")
			.push_bind(pattern)
			.push(ESCAPE)
			.push(")");
	}
	if let Some(start) = q.start_date {
		qb.push(" AND created_at >= ").push_bind(start);
	}
	if let Some(end) = q.end_date {
		qb.push(" AND created_at <= ").push_bind(end);
	}
	for (column, value) in [
		("service", &q.service),
		("action", &q.action),
		("resource_type", &q.resource_type),
		("resource_id", &q.resource_id),
		("actor_type", &q.actor_type),
		("actor_id", &q.actor_id),
		("environment", &q.environment),
	] {
		if let Some(value) = value {
			qb.push(format_args!(" AND {column} = ")).push_bind(value);
		}
	}
}

/// `activity_log.created_at` is `timestamptz`.
fn push_activity_cursor<'a>(
	qb: &mut QueryBuilder<'a, Postgres>,
	after: Option<&'a CursorPosition>,
) {
	if let Some(after) = after {
		qb.push(" AND (date_trunc('milliseconds', created_at), id) < (")
			.push_bind(after.created_at.and_utc())
			.push("::timestamptz, ")
			.push_bind(&after.id)
			.push(")");
	}
}

fn push_page(qb: &mut QueryBuilder<'_, Postgres>, limit: i64, offset: i64) {
	qb.push(CURSOR_ORDER)
		.push(" LIMIT ")
		.push_bind(limit)
		.push(" OFFSET ")
		.push_bind(offset);
}

pub async fn list_logs(
	db: &PgPool,
	organization_id: &str,
	q: &ListLogsQuery,
	after: Option<&CursorPosition>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<ActivityLogRow>> {
	let mut qb = QueryBuilder::new(format!("SELECT {ACTIVITY_LOG_COLUMNS} FROM activity_log"));
	push_log_filters(&mut qb, organization_id, q);
	push_activity_cursor(&mut qb, after);
	push_page(&mut qb, limit, offset);
	qb.build_query_as().fetch_all(db).await
}

/// Rows per level for the filters; their sum is the total.
pub async fn count_logs_by_level(
	db: &PgPool,
	organization_id: &str,
	q: &ListLogsQuery,
) -> sqlx::Result<Vec<(String, i64)>> {
	let mut qb = QueryBuilder::new("SELECT level, count(*) FROM activity_log");
	push_log_filters(&mut qb, organization_id, q);
	qb.push(" GROUP BY level");
	qb.build_query_as().fetch_all(db).await
}

pub async fn find_log(
	db: &PgPool,
	organization_id: &str,
	log_id: &str,
) -> sqlx::Result<Option<ActivityLogRow>> {
	sqlx::query_as(&format!(
		"SELECT {ACTIVITY_LOG_COLUMNS} FROM activity_log WHERE id = $1 AND organization_id = $2 LIMIT 1"
	))
	.bind(log_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// The contact's `info` audit rows (`activity_log_idx_org_resource`).
const CONTACT_HISTORY_WHERE: &str = " WHERE organization_id = $1 AND resource_type = 'contact' \
	AND resource_id = $2 AND level = 'info'";

pub async fn count_contact_history(
	db: &PgPool,
	organization_id: &str,
	contact_id: &str,
) -> sqlx::Result<i64> {
	sqlx::query_scalar(&format!(
		"SELECT count(*) FROM activity_log{CONTACT_HISTORY_WHERE}"
	))
	.bind(organization_id)
	.bind(contact_id)
	.fetch_one(db)
	.await
}

pub async fn contact_history(
	db: &PgPool,
	organization_id: &str,
	contact_id: &str,
	after: Option<&CursorPosition>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<ActivityLogRow>> {
	let mut qb = QueryBuilder::new(format!(
		"SELECT {ACTIVITY_LOG_COLUMNS} FROM activity_log WHERE organization_id = "
	));
	qb.push_bind(organization_id)
		.push(" AND resource_type = 'contact' AND resource_id = ")
		.push_bind(contact_id)
		.push(" AND level = 'info'");
	push_activity_cursor(&mut qb, after);
	push_page(&mut qb, limit, offset);
	qb.build_query_as().fetch_all(db).await
}

/// `(id, name, email, image)` of the given users.
pub async fn users_by_id(
	db: &PgPool,
	ids: &[String],
) -> sqlx::Result<Vec<(String, String, String, Option<String>)>> {
	if ids.is_empty() {
		return Ok(Vec::new());
	}
	sqlx::query_as(r#"SELECT id, name, email, image FROM "user" WHERE id = ANY($1)"#)
		.bind(ids)
		.fetch_all(db)
		.await
}

/// `(id, name)` of the given API keys.
pub async fn api_key_names(
	db: &PgPool,
	ids: &[String],
) -> sqlx::Result<Vec<(String, Option<String>)>> {
	if ids.is_empty() {
		return Ok(Vec::new());
	}
	sqlx::query_as("SELECT id, name FROM apikey WHERE id = ANY($1)")
		.bind(ids)
		.fetch_all(db)
		.await
}

// ─── email_log ─────────────────────────────────────────────────────────

/// `EXISTS` an event of `event_type` for the outer query's `email_log` row.
/// `event_type` is one of the fixed `email_event_type` names.
fn has_event(event_type: &'static str) -> String {
	format!(
		"EXISTS (SELECT 1 FROM email_event ev WHERE ev.email_log_id = email_log.id \
		 AND ev.type = '{event_type}')"
	)
}

/// `WHERE` for `GET /v1/emails`, starting with the organization and the
/// API key's sender scope.
pub fn push_email_filters<'a>(
	qb: &mut QueryBuilder<'a, Postgres>,
	organization_id: &'a str,
	scope: &'a EmailScope,
	q: &'a ListEmailLogsQuery,
) {
	qb.push(" WHERE email_log.organization_id = ")
		.push_bind(organization_id);
	scope.push_filter(qb, "email_log.from_email");
	match &q.status {
		Some(EmailStatusFilter::HasEvent(event_type)) => {
			qb.push(" AND ").push(has_event(event_type));
		}
		Some(EmailStatusFilter::Status(status)) => {
			qb.push(" AND email_log.status = ")
				.push_bind(status)
				.push("::email_status");
		}
		None => {}
	}
	if let Some(domain) = &q.domain {
		// No such domain in the organization matches nothing.
		qb.push(" AND email_log.domain_id = (SELECT id FROM domain WHERE domain = ")
			.push_bind(domain)
			.push(" AND organization_id = ")
			.push_bind(organization_id)
			.push(" LIMIT 1)");
	}
	if let Some(api_key_id) = &q.api_key_id {
		qb.push(" AND email_log.apikey_id = ").push_bind(api_key_id);
	}
	if let Some(start) = q.start_date {
		qb.push(" AND email_log.created_at >= ")
			.push_bind(start.naive_utc());
	}
	if let Some(end) = q.end_date {
		qb.push(" AND email_log.created_at <= ")
			.push_bind(end.naive_utc());
	}
	if let Some(search) = &q.search {
		let pattern = contains_pattern(search);
		qb.push(" AND (email_log.subject ILIKE ")
			.push_bind(pattern.clone())
			.push(ESCAPE)
			.push(" OR email_log.from_email ILIKE ")
			.push_bind(pattern)
			.push(ESCAPE)
			.push(")");
	}
	if let Some(recipient) = &q.recipient {
		qb.push(" AND email_log.to_emails @> ")
			.push_bind(sqlx::types::Json([recipient.as_str()]));
	}
}

/// `email_log.created_at` is `timestamp` (UTC wall time).
fn push_email_cursor<'a>(qb: &mut QueryBuilder<'a, Postgres>, after: Option<&'a CursorPosition>) {
	if let Some(after) = after {
		qb.push(" AND (date_trunc('milliseconds', email_log.created_at), email_log.id) < (")
			.push_bind(after.created_at)
			.push("::timestamp, ")
			.push_bind(&after.id)
			.push(")");
	}
}

fn push_email_page(qb: &mut QueryBuilder<'_, Postgres>, limit: i64, offset: i64) {
	qb.push(
		" ORDER BY date_trunc('milliseconds', email_log.created_at) DESC, email_log.id DESC LIMIT ",
	)
	.push_bind(limit)
	.push(" OFFSET ")
	.push_bind(offset);
}

/// The event types of `email_log` (one indexed lookup per returned row).
const EVENT_TYPES: &str = "ARRAY(SELECT e.type::text FROM email_event e WHERE e.email_log_id = email_log.id) AS event_types";

pub async fn count_email_logs(
	db: &PgPool,
	organization_id: &str,
	scope: &EmailScope,
	q: &ListEmailLogsQuery,
) -> sqlx::Result<i64> {
	let mut qb = QueryBuilder::new("SELECT count(*) FROM email_log");
	push_email_filters(&mut qb, organization_id, scope, q);
	qb.build_query_scalar().fetch_one(db).await
}

pub async fn list_email_logs(
	db: &PgPool,
	organization_id: &str,
	scope: &EmailScope,
	q: &ListEmailLogsQuery,
	after: Option<&CursorPosition>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<EmailLogListRow>> {
	let mut qb = QueryBuilder::new(format!(
		"SELECT email_log.id, email_log.subject, email_log.from_email, email_log.to_emails, \
		 email_log.status::text AS status, email_log.created_at, email_log.attachments, \
		 email_log.source::text AS source, email_log.tags, {EVENT_TYPES} FROM email_log"
	));
	push_email_filters(&mut qb, organization_id, scope, q);
	push_email_cursor(&mut qb, after);
	push_email_page(&mut qb, limit, offset);
	qb.build_query_as().fetch_all(db).await
}

pub async fn find_live_email_log(
	db: &PgPool,
	email_log_id: &str,
) -> sqlx::Result<Option<LiveEmailLogRow>> {
	sqlx::query_as(&format!(
		"SELECT id, organization_id, subject, from_email, to_emails, status::text AS status, \
		 created_at, attachments, source::text AS source, {EVENT_TYPES} \
		 FROM email_log WHERE id = $1 LIMIT 1"
	))
	.bind(email_log_id)
	.fetch_optional(db)
	.await
}

/// The organization's email `id`, if the scope allows its sender.
pub async fn find_email_log(
	db: &PgPool,
	organization_id: &str,
	scope: &EmailScope,
	id: &str,
) -> sqlx::Result<Option<EmailLogRow>> {
	let mut qb = QueryBuilder::new(
		"SELECT id, message_id, rfc_message_id, organization_id, domain_id, user_id, apikey_id, \
		 from_email, from_name, to_emails, cc_emails, bcc_emails, reply_to, subject, text_body, \
		 html_body, raw_message, attachments, idempotency_key, status::text AS status, \
		 priority::text AS priority, source::text AS source, tags, error_message, provider, \
		 provider_message_id, size, headers, sent_at, delivered_at, failed_at, created_at, updated_at \
		 FROM email_log WHERE id = ",
	);
	qb.push_bind(id)
		.push(" AND organization_id = ")
		.push_bind(organization_id);
	scope.push_filter(&mut qb, "email_log.from_email");
	qb.push(" LIMIT 1");
	qb.build_query_as().fetch_optional(db).await
}

/// Events returned per email. Opens and clicks are stored per request, so a
/// scanner hitting one link in a loop could otherwise make a response
/// unbounded. The oldest are kept: they carry the delivery lifecycle.
pub const MAX_EVENTS_PER_EMAIL: i64 = 500;

/// The email's events, oldest first; empty unless the email is the
/// organization's.
pub async fn email_events(
	db: &PgPool,
	organization_id: &str,
	email_log_id: &str,
) -> sqlx::Result<Vec<EmailEventRow>> {
	sqlx::query_as(
		"SELECT ev.id, ev.type::text AS type, ev.metadata, ev.request_headers, ev.client_ip, ev.created_at \
		 FROM email_event ev JOIN email_log l ON l.id = ev.email_log_id \
		 WHERE ev.email_log_id = $1 AND l.organization_id = $2 ORDER BY ev.created_at ASC LIMIT $3",
	)
	.bind(email_log_id)
	.bind(organization_id)
	.bind(MAX_EVENTS_PER_EMAIL)
	.fetch_all(db)
	.await
}

// ─── Send origin ───────────────────────────────────────────────────────

/// `(email_log_id, campaign id, campaign name)` for the page's emails.
pub async fn campaign_origins(
	db: &PgPool,
	organization_id: &str,
	email_log_ids: &[String],
) -> sqlx::Result<Vec<(String, String, String)>> {
	sqlx::query_as(
		"SELECT r.email_log_id, c.id, c.name FROM campaign_recipient r \
		 JOIN campaign c ON c.id = r.campaign_id \
		 WHERE r.email_log_id = ANY($1) AND c.organization_id = $2",
	)
	.bind(email_log_ids)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// `(email_log_id, automation id, automation name)` for the page's emails.
pub async fn automation_origins(
	db: &PgPool,
	organization_id: &str,
	email_log_ids: &[String],
) -> sqlx::Result<Vec<(String, String, String)>> {
	sqlx::query_as(
		"SELECT s.email_log_id, a.id, a.name FROM automation_step_run s \
		 JOIN automation_enrollment en ON en.id = s.enrollment_id \
		 JOIN automation a ON a.id = en.automation_id \
		 WHERE s.email_log_id = ANY($1) AND a.organization_id = $2",
	)
	.bind(email_log_ids)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// The campaign named by the email's `campaign` tag, else by its
/// recipient row.
pub async fn find_campaign_origin(
	db: &PgPool,
	organization_id: &str,
	email_log_id: &str,
	tagged_campaign_id: Option<&str>,
) -> sqlx::Result<Option<(String, String)>> {
	match tagged_campaign_id.filter(|id| !id.is_empty()) {
		Some(campaign_id) => {
			sqlx::query_as(
				"SELECT id, name FROM campaign WHERE id = $1 AND organization_id = $2 LIMIT 1",
			)
			.bind(campaign_id)
			.bind(organization_id)
			.fetch_optional(db)
			.await
		}
		None => {
			sqlx::query_as(
				"SELECT id, name FROM campaign WHERE organization_id = $2 AND id = \
				 (SELECT campaign_id FROM campaign_recipient WHERE email_log_id = $1 LIMIT 1)",
			)
			.bind(email_log_id)
			.bind(organization_id)
			.fetch_optional(db)
			.await
		}
	}
}

/// The automation named by the email's `automation` tag, else by the step
/// run that sent it.
pub async fn find_automation_origin(
	db: &PgPool,
	organization_id: &str,
	email_log_id: &str,
	tagged_automation_id: Option<&str>,
) -> sqlx::Result<Option<(String, String)>> {
	match tagged_automation_id.filter(|id| !id.is_empty()) {
		Some(automation_id) => {
			sqlx::query_as(
				"SELECT id, name FROM automation WHERE id = $1 AND organization_id = $2 LIMIT 1",
			)
			.bind(automation_id)
			.bind(organization_id)
			.fetch_optional(db)
			.await
		}
		None => {
			sqlx::query_as(
				"SELECT id, name FROM automation WHERE organization_id = $2 AND id = \
				 (SELECT en.automation_id FROM automation_step_run s \
				  JOIN automation_enrollment en ON en.id = s.enrollment_id \
				  WHERE s.email_log_id = $1 LIMIT 1)",
			)
			.bind(email_log_id)
			.bind(organization_id)
			.fetch_optional(db)
			.await
		}
	}
}

// ─── Stats ─────────────────────────────────────────────────────────────

/// Most buckets one stats response holds: 27 years of days or 416 days of
/// hours, beyond any plan's retention.
pub const MAX_STATS_BUCKETS: i64 = 10_000;

/// Buckets by UTC day or hour; `created_at` holds UTC wall time, and the
/// bucket is formatted in SQL as an ISO string.
pub fn email_stats_query<'a>(
	organization_id: &'a str,
	scope: &'a EmailScope,
	q: &'a EmailStatsQuery,
) -> QueryBuilder<'a, Postgres> {
	let bucket = if q.hourly {
		"date_trunc('hour', email_log.created_at)"
	} else {
		"date_trunc('day', email_log.created_at)"
	};
	let mut qb = QueryBuilder::new(format!(
		"SELECT to_char({bucket}, 'YYYY-MM-DD\"T\"HH24:MI:SS\".000Z\"') AS date, \
		 count(*) FILTER (WHERE email_log.status != 'pending') AS sent, \
		 count(*) FILTER (WHERE email_log.status = 'delivered') AS delivered, \
		 count(*) FILTER (WHERE email_log.status = 'bounced') AS bounced, \
		 count(*) FILTER (WHERE email_log.status = 'spam') AS spam, \
		 count(*) FILTER (WHERE email_log.status = 'bounced' AND email_log.error_message ILIKE '%PermanentFailure%') AS permanent, \
		 count(*) FILTER (WHERE email_log.status = 'bounced' AND email_log.error_message ILIKE '%TransientFailure%') AS transient, \
		 count(*) FILTER (WHERE email_log.status = 'bounced' AND email_log.error_message NOT ILIKE '%PermanentFailure%' \
		   AND email_log.error_message NOT ILIKE '%TransientFailure%') AS undetermined, \
		 count(*) FILTER (WHERE {}) AS opened \
		 FROM email_log WHERE email_log.organization_id = ",
		has_event("opened")
	));
	qb.push_bind(organization_id);
	scope.push_filter(&mut qb, "email_log.from_email");
	if let Some(domain_id) = &q.domain_id {
		// An id or a name; no such domain in the organization matches nothing.
		qb.push(" AND email_log.domain_id = (SELECT id FROM domain WHERE (id = ")
			.push_bind(domain_id)
			.push(" OR domain = ")
			.push_bind(domain_id)
			.push(") AND organization_id = ")
			.push_bind(organization_id)
			.push(" LIMIT 1)");
	}
	if let Some(start) = q.start_date {
		qb.push(" AND email_log.created_at >= ")
			.push_bind(start.naive_utc());
	}
	if let Some(end) = q.end_date {
		qb.push(" AND email_log.created_at <= ")
			.push_bind(end.naive_utc());
	}
	qb.push(format_args!(
		" GROUP BY {bucket} ORDER BY {bucket} LIMIT {MAX_STATS_BUCKETS}"
	));
	qb
}

pub async fn email_stats(
	db: &PgPool,
	organization_id: &str,
	scope: &EmailScope,
	q: &EmailStatsQuery,
) -> sqlx::Result<Vec<EmailStatsRow>> {
	email_stats_query(organization_id, scope, q)
		.build_query_as()
		.fetch_all(db)
		.await
}

// ─── Engagement ────────────────────────────────────────────────────────

/// `WITH ev AS (...)`: one row per open or click of the organization's
/// emails, with the context captured at open/click time. Events recorded
/// before capture existed have no `machine` flag and count as human.
fn push_events_cte<'a>(
	qb: &mut QueryBuilder<'a, Postgres>,
	organization_id: &'a str,
	scope: &'a EmailScope,
	q: &'a EngagementQuery,
) {
	qb.push(
		"WITH ev AS (SELECT e.email_log_id AS email_id, e.type, e.created_at, \
		 coalesce((e.metadata->>'machine')::boolean, false) AS machine, \
		 e.metadata->>'client' AS client, e.metadata->>'inferred' AS inferred, \
		 e.metadata->>'device' AS device, e.metadata->>'country' AS country \
		 FROM email_event e JOIN email_log l ON l.id = e.email_log_id \
		 WHERE l.organization_id = ",
	)
	.push_bind(organization_id)
	.push(" AND e.type IN ('opened', 'clicked')");
	scope.push_filter(qb, "l.from_email");
	if let Some(start) = q.start_date {
		qb.push(" AND e.created_at >= ")
			.push_bind(start.naive_utc());
	}
	if let Some(end) = q.end_date {
		qb.push(" AND e.created_at <= ").push_bind(end.naive_utc());
	}
	if let Some(campaign_id) = &q.campaign_id {
		qb.push(
			" AND EXISTS (SELECT 1 FROM campaign_recipient r WHERE r.email_log_id = l.id AND r.campaign_id = ",
		)
		.push_bind(campaign_id)
		.push(")");
	}
	qb.push(")");
}

pub async fn engagement_totals(
	db: &PgPool,
	organization_id: &str,
	scope: &EmailScope,
	q: &EngagementQuery,
) -> sqlx::Result<EngagementTotals> {
	let mut qb = QueryBuilder::new("");
	push_events_cte(&mut qb, organization_id, scope, q);
	qb.push(
		" SELECT \
		 count(DISTINCT email_id) FILTER (WHERE type = 'opened' AND NOT machine)::int AS opens, \
		 (count(DISTINCT email_id) FILTER (WHERE type = 'opened') \
		  - count(DISTINCT email_id) FILTER (WHERE type = 'opened' AND NOT machine))::int AS machine_opens, \
		 count(DISTINCT email_id) FILTER (WHERE type = 'clicked' AND NOT machine)::int AS clicks \
		 FROM ev",
	);
	qb.build_query_as().fetch_one(db).await
}

/// The top [`TOP_N`] values of one dimension, by distinct emails.
pub async fn engagement_buckets(
	db: &PgPool,
	organization_id: &str,
	scope: &EmailScope,
	q: &EngagementQuery,
	dimension: Dimension,
) -> sqlx::Result<Vec<EngagementBucket>> {
	let mut qb = QueryBuilder::new("");
	push_events_cte(&mut qb, organization_id, scope, q);
	qb.push(match dimension {
		// Opens inferred from a click have no email client.
		Dimension::Client => {
			" SELECT coalesce(client, 'Unknown') AS name, count(DISTINCT email_id)::int AS count \
			 FROM ev WHERE type = 'opened' AND NOT machine AND inferred IS NULL"
		}
		Dimension::Device => {
			" SELECT device AS name, count(DISTINCT email_id)::int AS count \
			 FROM ev WHERE NOT machine AND device IS NOT NULL"
		}
		Dimension::Country => {
			" SELECT country AS name, count(DISTINCT email_id)::int AS count \
			 FROM ev WHERE NOT machine AND country IS NOT NULL"
		}
	})
	.push(" GROUP BY 1 ORDER BY 2 DESC LIMIT ")
	.push_bind(TOP_N);
	qb.build_query_as().fetch_all(db).await
}

#[derive(Debug, Clone, Copy)]
pub enum Dimension {
	Client,
	Device,
	Country,
}

/// `(day 0 = Monday, hour, count)` of each email's first human open, in
/// `time_zone`.
pub async fn engagement_heatmap(
	db: &PgPool,
	organization_id: &str,
	scope: &EmailScope,
	q: &EngagementQuery,
	time_zone: &TimeZone,
) -> sqlx::Result<Vec<(i32, i32, i32)>> {
	let mut qb = QueryBuilder::new("");
	push_events_cte(&mut qb, organization_id, scope, q);
	qb.push(
		", first_open AS (SELECT email_id, min(created_at) AS at FROM ev \
		 WHERE type = 'opened' AND NOT machine GROUP BY email_id), \
		 local AS (SELECT (at AT TIME ZONE 'UTC') AT TIME ZONE ",
	);
	match time_zone {
		TimeZone::Named(name) => qb.push_bind(name),
		// An interval is an offset east of UTC (the ISO sign), unlike a
		// '+05:30' string, which Postgres reads as POSIX (inverted).
		TimeZone::Offset { minutes, .. } => qb
			.push("make_interval(mins => ")
			.push_bind(*minutes)
			.push(")"),
	};
	qb.push(
		" AS at FROM first_open) \
		 SELECT (extract(isodow FROM at)::int - 1) AS day, extract(hour FROM at)::int AS hour, \
		 count(*)::int AS count FROM local GROUP BY 1, 2",
	);
	qb.build_query_as().fetch_all(db).await
}

// ─── Contact activity ──────────────────────────────────────────────────

/// ` WHERE` the organization's emails to `email` that the scope allows.
fn push_contact_where<'a>(
	qb: &mut QueryBuilder<'a, Postgres>,
	organization_id: &'a str,
	scope: &'a EmailScope,
	email: &'a str,
) {
	qb.push(" WHERE email_log.organization_id = ")
		.push_bind(organization_id)
		.push(" AND email_log.to_emails @> ")
		.push_bind(sqlx::types::Json([email]));
	scope.push_filter(qb, "email_log.from_email");
}

pub async fn count_contact_emails(
	db: &PgPool,
	organization_id: &str,
	scope: &EmailScope,
	email: &str,
) -> sqlx::Result<i64> {
	let mut qb = QueryBuilder::new("SELECT count(*) FROM email_log");
	push_contact_where(&mut qb, organization_id, scope, email);
	qb.build_query_scalar().fetch_one(db).await
}

pub async fn contact_emails(
	db: &PgPool,
	organization_id: &str,
	scope: &EmailScope,
	q: &ContactActivityQuery,
	after: Option<&CursorPosition>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<ContactEmailRow>> {
	let mut qb = QueryBuilder::new(
		"SELECT email_log.id, email_log.subject, email_log.from_email, email_log.to_emails, \
		 email_log.status::text AS status, email_log.sent_at, email_log.delivered_at, \
		 email_log.failed_at, email_log.error_message, email_log.created_at FROM email_log",
	);
	push_contact_where(&mut qb, organization_id, scope, &q.email);
	push_email_cursor(&mut qb, after);
	push_email_page(&mut qb, limit, offset);
	qb.build_query_as().fetch_all(db).await
}

/// The events of a page of emails, oldest first, in one query, at most
/// [`MAX_EVENTS_PER_EMAIL`] per email.
pub async fn events_for_emails(
	db: &PgPool,
	email_log_ids: &[String],
) -> sqlx::Result<Vec<EmailEventBrief>> {
	if email_log_ids.is_empty() {
		return Ok(Vec::new());
	}
	sqlx::query_as(
		"SELECT email_log_id, id, type, metadata, created_at FROM ( \
		   SELECT email_log_id, id, type::text AS type, metadata, created_at, \
		   row_number() OVER (PARTITION BY email_log_id ORDER BY created_at) AS n \
		   FROM email_event WHERE email_log_id = ANY($1) \
		 ) ev WHERE n <= $2 ORDER BY created_at ASC",
	)
	.bind(email_log_ids)
	.bind(MAX_EVENTS_PER_EMAIL)
	.fetch_all(db)
	.await
}

/// Lifetime counts for the recipient address.
pub async fn contact_engagement_stats(
	db: &PgPool,
	organization_id: &str,
	scope: &EmailScope,
	email: &str,
) -> sqlx::Result<EngagementInputs> {
	let has = |event_type| format!("COUNT(*) FILTER (WHERE {})::int", has_event(event_type));
	let mut qb = QueryBuilder::new(format!(
		"SELECT COUNT(*)::int AS total, \
		 COUNT(*) FILTER (WHERE email_log.sent_at IS NOT NULL)::int AS sent, \
		 COUNT(*) FILTER (WHERE email_log.delivered_at IS NOT NULL)::int AS delivered, \
		 COUNT(*) FILTER (WHERE email_log.failed_at IS NOT NULL)::int AS failed, \
		 {} AS opened, {} AS clicked, {} AS bounced, {} AS complained FROM email_log",
		has("opened"),
		has("clicked"),
		has("bounced"),
		has("complaint"),
	));
	push_contact_where(&mut qb, organization_id, scope, email);
	qb.build_query_as().fetch_one(db).await
}

// ─── Onboarding ────────────────────────────────────────────────────────

pub async fn user_email(db: &PgPool, user_id: &str) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(r#"SELECT email FROM "user" WHERE id = $1 LIMIT 1"#)
		.bind(user_id)
		.fetch_optional(db)
		.await
}

pub async fn is_member(db: &PgPool, user_id: &str, organization_id: &str) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM member WHERE user_id = $1 AND organization_id = $2)",
	)
	.bind(user_id)
	.bind(organization_id)
	.fetch_one(db)
	.await
}

/// An onboarding test email: `(id, organization_id, apikey_id, from_email,
/// subject)`.
pub type OnboardingCandidate = (String, String, Option<String>, String, String);

/// Who claims onboarding test emails, and which ones.
pub struct OnboardingClaim<'a> {
	pub subjects: &'a [String],
	/// `onboarding@<ONBOARDING_TEST_DOMAIN>`, lowercase: the only sender
	/// whose emails can be claimed.
	pub sender: &'a str,
	/// The user's address; matched in any case.
	pub to: &'a str,
	pub user_id: &'a str,
	pub organization_id: &'a str,
}

/// A user normally has one onboarding send; this only bounds the claim loop.
pub const MAX_ONBOARDING_CANDIDATES: i64 = 20;

/// Onboarding test emails the platform sent to the user, newest first, that
/// are already in this organization or still in one the user is not a
/// member of (the platform's).
///
/// - The sender must be exactly the platform's onboarding address. Only the
///   platform sends from that domain (it is reserved, so no customer can
///   add it), so another organization's "Hello World!" to this user is
///   never claimable, whatever its subject.
/// - An onboarding email that another of the user's workspaces already
///   claimed stays there: the user is a member of that organization.
pub async fn onboarding_candidates(
	db: &PgPool,
	claim: &OnboardingClaim<'_>,
) -> sqlx::Result<Vec<OnboardingCandidate>> {
	sqlx::query_as(&format!(
		"SELECT id, organization_id, apikey_id, from_email, subject FROM email_log \
		 WHERE subject = ANY($1) \
		   AND lower({}) = $2 \
		   AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(to_emails) AS addr(email) \
		     WHERE lower(addr.email) = lower($3)) \
		   AND (organization_id = $5 OR NOT EXISTS (SELECT 1 FROM member m \
		     WHERE m.user_id = $4 AND m.organization_id = email_log.organization_id)) \
		 ORDER BY created_at DESC LIMIT $6",
		sender_address_sql("from_email")
	))
	.bind(claim.subjects)
	.bind(claim.sender)
	.bind(claim.to)
	.bind(claim.user_id)
	.bind(claim.organization_id)
	.bind(MAX_ONBOARDING_CANDIDATES)
	.fetch_all(db)
	.await
}

/// Moves the email into the organization, if it is still in
/// `from_organization_id` (where the candidate query found it). Returns
/// whether it moved.
pub async fn claim_email_log(
	db: &PgPool,
	email_log_id: &str,
	from_organization_id: &str,
	organization_id: &str,
	apikey_id: &str,
	user_id: &str,
) -> sqlx::Result<bool> {
	sqlx::query(
		"UPDATE email_log SET organization_id = $3, apikey_id = $4, user_id = $5, updated_at = $6 \
		 WHERE id = $1 AND organization_id = $2",
	)
	.bind(email_log_id)
	.bind(from_organization_id)
	.bind(organization_id)
	.bind(apikey_id)
	.bind(user_id)
	.bind(now_ms().naive_utc())
	.execute(db)
	.await
	.map(|done| done.rows_affected() > 0)
}

/// The new values of the activity rows of an onboarding email.
pub struct ActivityAttribution<'a> {
	/// The organization the email was claimed from: only its activity rows
	/// for the email are moved, never another organization's.
	pub claimed_from: &'a str,
	pub organization_id: &'a str,
	pub user_id: &'a str,
	pub apikey_id: &'a str,
	pub request_body: &'a Value,
	pub request_details: &'a Value,
	pub metadata: &'a Value,
}

/// Re-attributes the email's activity rows in the organization it was
/// claimed from; returns how many were updated.
pub async fn attribute_activity(
	db: &PgPool,
	email_log_id: &str,
	values: &ActivityAttribution<'_>,
) -> sqlx::Result<u64> {
	sqlx::query(
		"UPDATE activity_log SET organization_id = $2, user_id = $3, actor_type = 'api_key', actor_id = $4, \
		 request_body = $5, request_details = $6, metadata = $7, status_code = 200, service = 'mail', \
		 action = 'sent', resource_type = 'email', resource_id = $1 \
		 WHERE organization_id = $8 \
		   AND (resource_id = $1 OR metadata->>'email_log_id' = $1 OR metadata->>'id' = $1)",
	)
	.bind(email_log_id)
	.bind(values.organization_id)
	.bind(values.user_id)
	.bind(values.apikey_id)
	.bind(sqlx::types::Json(values.request_body))
	.bind(sqlx::types::Json(values.request_details))
	.bind(sqlx::types::Json(values.metadata))
	.bind(values.claimed_from)
	.execute(db)
	.await
	.map(|done| done.rows_affected())
}

pub async fn domain_id_by_name(db: &PgPool, domain: &str) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar("SELECT id FROM domain WHERE domain = $1 LIMIT 1")
		.bind(domain)
		.fetch_optional(db)
		.await
}

pub struct NewOnboardingEmail<'a> {
	pub id: &'a str,
	pub message_id: &'a str,
	pub organization_id: &'a str,
	pub domain_id: &'a str,
	pub user_id: &'a str,
	pub apikey_id: &'a str,
	pub from_email: &'a str,
	pub from_name: &'a str,
	pub to: &'a str,
	pub subject: &'a str,
	pub text: &'a str,
	pub size: i64,
}

pub async fn insert_onboarding_email(
	db: &PgPool,
	new: &NewOnboardingEmail<'_>,
) -> sqlx::Result<String> {
	sqlx::query_scalar(
		"INSERT INTO email_log (id, message_id, organization_id, domain_id, user_id, apikey_id, from_email, \
		 from_name, to_emails, subject, text_body, html_body, status, provider, size, sent_at) \
		 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11, 'sent', 'kumomta', $12, $13) RETURNING id",
	)
	.bind(new.id)
	.bind(new.message_id)
	.bind(new.organization_id)
	.bind(new.domain_id)
	.bind(new.user_id)
	.bind(new.apikey_id)
	.bind(new.from_email)
	.bind(new.from_name)
	.bind(sqlx::types::Json([new.to]))
	.bind(new.subject)
	.bind(new.text)
	.bind(new.size)
	.bind(now_ms().naive_utc())
	.fetch_one(db)
	.await
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::validate::{ListEmailLogsQuery, ListLogsQuery};

	/// The fix in commit 4bd24eded: the event filter must correlate to the
	/// `email_log` row of the query it is in (it once referenced a table
	/// alias the query did not have, which was a 500).
	#[test]
	fn event_filter_correlates_to_the_outer_email_log() {
		let q = ListEmailLogsQuery {
			status: Some(EmailStatusFilter::HasEvent("opened")),
			limit: 10,
			page: 1,
			..Default::default()
		};
		let mut list = QueryBuilder::new("SELECT email_log.id FROM email_log");
		push_email_filters(&mut list, "org_1", &EmailScope::All, &q);
		let sql = list.sql();
		assert!(sql.contains("ev.email_log_id = email_log.id"), "{sql}");
		assert!(sql.contains("ev.type = 'opened'"), "{sql}");
		assert!(sql.starts_with(
			"SELECT email_log.id FROM email_log WHERE email_log.organization_id = $1"
		));

		let mut count = QueryBuilder::new("SELECT count(*) FROM email_log");
		push_email_filters(&mut count, "org_1", &EmailScope::All, &q);
		assert!(count.sql().contains("ev.email_log_id = email_log.id"));
	}

	#[test]
	fn search_terms_match_literally() {
		assert_eq!(contains_pattern("abc"), "%abc%");
		assert_eq!(contains_pattern("100%"), "%100\\%%");
		assert_eq!(contains_pattern("a_b"), "%a\\_b%");
		assert_eq!(contains_pattern("c:\\x"), "%c:\\\\x%");
		let q = ListLogsQuery {
			event: Some("%".into()),
			search: Some("_".into()),
			limit: 10,
			page: 1,
			..Default::default()
		};
		let mut qb = QueryBuilder::new("SELECT 1 FROM activity_log");
		push_log_filters(&mut qb, "org_1", &q);
		assert_eq!(qb.sql().matches("ESCAPE '\\'").count(), 3, "{}", qb.sql());
	}

	#[test]
	fn log_filters_build_one_or_group_for_status_codes() {
		let q = ListLogsQuery {
			status_codes: crate::validate::parse_status_codes("successes,errors,404"),
			service: Some("mail".into()),
			limit: 10,
			page: 1,
			..Default::default()
		};
		let mut qb = QueryBuilder::new("SELECT 1 FROM activity_log");
		push_log_filters(&mut qb, "org_1", &q);
		assert_eq!(
			qb.sql(),
			"SELECT 1 FROM activity_log WHERE organization_id = $1 AND ((status_code >= 200 AND status_code < 400) OR status_code >= 400 OR status_code = $2) AND service = $3"
		);
	}

	#[test]
	fn stats_bucket_by_the_requested_interval() {
		let hourly = EmailStatsQuery {
			hourly: true,
			..Default::default()
		};
		let sql = email_stats_query("org", &EmailScope::All, &hourly)
			.sql()
			.to_string();
		assert!(sql.contains("GROUP BY date_trunc('hour', email_log.created_at) ORDER BY date_trunc('hour', email_log.created_at)"));
		let daily = EmailStatsQuery::default();
		assert!(
			email_stats_query("org", &EmailScope::All, &daily)
				.sql()
				.contains("date_trunc('day'")
		);
	}
}
