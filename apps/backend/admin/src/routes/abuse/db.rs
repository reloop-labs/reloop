//! Every SQL query the abuse routes and the `abuse.suspected` subscriber run.
//! `abuse_event` and `organization.restricted_at` are `timestamptz`, read
//! and written as `DateTime<Utc>`; the older `timestamp` columns
//! (`updated_at`, `suspect_updated_at`, `admin_audit_log.created_at`) take
//! the same instant as a naive UTC value.

use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::{FromRow, PgConnection, PgPool, Postgres, QueryBuilder};

use super::{
	models::{AbuseEventItem, EventSeverity, EventStatus, QueueRow, QueueStats, QueueStatus},
	rules::{self, Source},
};

/// An event to store, already cleaned (`rules::clean_*`).
#[derive(Debug, Clone, PartialEq)]
pub struct NewAbuseEvent {
	pub organization_id: String,
	pub email_log_id: Option<String>,
	pub source: Source,
	pub severity: &'static str,
	pub action: &'static str,
	pub strong_evidence: bool,
	pub reasons: Vec<String>,
	pub evidence: Vec<String>,
	pub from_email: Option<String>,
	pub subject: Option<String>,
	pub recipient_count: Option<i32>,
	pub urls: Vec<String>,
	pub body_excerpt: Option<String>,
}

/// `abe_<cuid2>`, as drizzle's `$defaultFn` generates it.
pub fn new_event_id() -> String {
	format!("abe_{}", cuid2::create_id())
}

/// Inserts the event, or nothing when the organization does not exist.
/// Returns the new id.
pub async fn insert_event(
	db: &PgPool,
	event: &NewAbuseEvent,
	now: DateTime<Utc>,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		r#"INSERT INTO abuse_event (id, organization_id, email_log_id, source, severity, action,
			strong_evidence, reasons, evidence, from_email, subject, recipient_count, urls,
			body_excerpt, status, created_at)
		SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, 'open', $15
		WHERE EXISTS (SELECT 1 FROM organization WHERE id = $2)
		RETURNING id"#,
	)
	.bind(new_event_id())
	.bind(&event.organization_id)
	.bind(&event.email_log_id)
	.bind(event.source.as_str())
	.bind(event.severity)
	.bind(event.action)
	.bind(event.strong_evidence)
	.bind(sqlx::types::Json(&event.reasons))
	.bind(sqlx::types::Json(&event.evidence))
	.bind(&event.from_email)
	.bind(&event.subject)
	.bind(event.recipient_count)
	.bind(sqlx::types::Json(&event.urls))
	.bind(&event.body_excerpt)
	.bind(now)
	.fetch_optional(db)
	.await
}

/// The organization row, locked for a restriction change.
#[derive(Debug, Clone, FromRow)]
pub struct OrgLock {
	pub status: String,
	pub restricted_at: Option<DateTime<Utc>>,
	pub restricted_by: Option<String>,
}

pub async fn lock_org(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<OrgLock>> {
	sqlx::query_as(
		"SELECT status::text AS status, restricted_at, restricted_by FROM organization WHERE id = $1 FOR UPDATE",
	)
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

/// Open phishing blocks (`rules::is_phishing_block`, not reputation) since
/// `since`. SMS-gateway, bulk, token-scorer, Rspamd and link-reputation-only
/// blocks are not counted.
pub async fn count_open_phishing_blocks(
	conn: &mut PgConnection,
	organization_id: &str,
	since: DateTime<Utc>,
) -> sqlx::Result<i64> {
	sqlx::query_scalar(
		r#"SELECT count(*) FROM abuse_event
		WHERE organization_id = $1 AND created_at >= $2 AND status = 'open'
			AND action = 'blocked' AND source <> 'reputation'
			AND evidence @> jsonb_build_array($3::text)"#,
	)
	.bind(organization_id)
	.bind(since)
	.bind(rules::PHISH_HIGH_EVIDENCE)
	.fetch_one(conn)
	.await
}

/// Clears the body excerpt and URLs of events past their retention:
/// dismissed or allowed ones after `reviewed_before`, all after
/// `all_before`. At most `batch` rows per call; returns how many.
pub async fn scrub_expired_content(
	db: &PgPool,
	reviewed_before: DateTime<Utc>,
	all_before: DateTime<Utc>,
	batch: i64,
) -> sqlx::Result<u64> {
	let result = sqlx::query(
		r#"UPDATE abuse_event SET body_excerpt = NULL, urls = '[]'::jsonb
		WHERE id IN (
			SELECT id FROM abuse_event
			WHERE (body_excerpt IS NOT NULL OR urls <> '[]'::jsonb)
				AND (created_at < $2
					OR (created_at < $1 AND (status = 'dismissed' OR action = 'allowed')))
			LIMIT $3
		)"#,
	)
	.bind(reviewed_before)
	.bind(all_before)
	.bind(batch)
	.execute(db)
	.await?;
	Ok(result.rows_affected())
}

/// Suspends the organization and records the restriction; flags it as a
/// phishing suspect.
pub async fn restrict_org(
	conn: &mut PgConnection,
	organization_id: &str,
	restricted_by: &str,
	reason: &str,
	message: &str,
	now: DateTime<Utc>,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE organization SET
			status = 'suspended', restricted_at = $2, restricted_by = $3,
			restriction_reason = $4, restriction_message = $5,
			is_suspect = true, suspect_reason = $4, suspect_severity = 'high',
			suspect_category = 'phishing', suspect_updated_at = $6, updated_at = $6
		WHERE id = $1"#,
	)
	.bind(organization_id)
	.bind(now)
	.bind(restricted_by)
	.bind(reason)
	.bind(message)
	.bind(now.naive_utc())
	.execute(conn)
	.await?;
	Ok(())
}

/// Whether the organization has an abuse restriction.
pub async fn is_restricted(conn: &mut PgConnection, organization_id: &str) -> sqlx::Result<bool> {
	Ok(sqlx::query_scalar::<_, bool>(
		"SELECT restricted_at IS NOT NULL FROM organization WHERE id = $1",
	)
	.bind(organization_id)
	.fetch_optional(conn)
	.await?
	.unwrap_or(false))
}

/// Clears the restriction columns and, when the organization was
/// restricted, the phishing suspect flag it set. Leaves `status` alone.
pub async fn clear_restriction(
	conn: &mut PgConnection,
	organization_id: &str,
	now: DateTime<Utc>,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE organization SET
			is_suspect = CASE WHEN restricted_at IS NOT NULL THEN false ELSE is_suspect END,
			suspect_reason = CASE WHEN restricted_at IS NOT NULL THEN NULL ELSE suspect_reason END,
			suspect_severity = CASE WHEN restricted_at IS NOT NULL THEN NULL ELSE suspect_severity END,
			suspect_category = CASE WHEN restricted_at IS NOT NULL THEN NULL ELSE suspect_category END,
			restricted_at = NULL, restricted_by = NULL,
			restriction_reason = NULL, restriction_message = NULL,
			updated_at = $2
		WHERE id = $1"#,
	)
	.bind(organization_id)
	.bind(now.naive_utc())
	.execute(conn)
	.await?;
	Ok(())
}

/// Reactivates the organization and clears the restriction and suspect flag.
pub async fn lift_org(
	conn: &mut PgConnection,
	organization_id: &str,
	now: DateTime<Utc>,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE organization SET
			status = 'active', restricted_at = NULL, restricted_by = NULL,
			restriction_reason = NULL, restriction_message = NULL,
			is_suspect = false, suspect_reason = NULL, suspect_severity = NULL,
			suspect_category = NULL, suspect_updated_at = $2, updated_at = $2
		WHERE id = $1"#,
	)
	.bind(organization_id)
	.bind(now.naive_utc())
	.execute(conn)
	.await?;
	Ok(())
}

/// Moves the organization's open events to `status`; returns how many.
pub async fn close_open_events(
	conn: &mut PgConnection,
	organization_id: &str,
	status: EventStatus,
	reviewed_by: &str,
	note: Option<&str>,
	now: DateTime<Utc>,
) -> sqlx::Result<u64> {
	let result = sqlx::query(
		r#"UPDATE abuse_event SET status = $2, reviewed_by = $3, reviewed_at = $4, review_note = $5
		WHERE organization_id = $1 AND status = 'open'"#,
	)
	.bind(organization_id)
	.bind(status.as_str())
	.bind(reviewed_by)
	.bind(now)
	.bind(note)
	.execute(conn)
	.await?;
	Ok(result.rows_affected())
}

/// `(organization_id, status)` of an event, locked.
pub async fn lock_event(
	conn: &mut PgConnection,
	event_id: &str,
) -> sqlx::Result<Option<(String, String)>> {
	sqlx::query_as("SELECT organization_id, status FROM abuse_event WHERE id = $1 FOR UPDATE")
		.bind(event_id)
		.fetch_optional(conn)
		.await
}

pub async fn dismiss_event(
	conn: &mut PgConnection,
	event_id: &str,
	reviewed_by: &str,
	note: Option<&str>,
	now: DateTime<Utc>,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE abuse_event SET status = 'dismissed', reviewed_by = $2, reviewed_at = $3,
			review_note = $4
		WHERE id = $1"#,
	)
	.bind(event_id)
	.bind(reviewed_by)
	.bind(now)
	.bind(note)
	.execute(conn)
	.await?;
	Ok(())
}

// ── Queue ──────────────────────────────────────────────────────────────────

/// The queue filters, already validated.
#[derive(Debug, Clone)]
pub struct QueueFilters {
	pub status: QueueStatus,
	/// `%term%`, escaped.
	pub pattern: Option<String>,
}

fn push_queue_filters(qb: &mut QueryBuilder<'_, Postgres>, filters: &QueueFilters) {
	match filters.status {
		QueueStatus::Open => qb.push(
			" WHERE o.restricted_at IS NULL
				AND o.id IN (SELECT organization_id FROM abuse_event WHERE status = 'open')",
		),
		QueueStatus::Restricted => qb.push(" WHERE o.restricted_at IS NOT NULL"),
		QueueStatus::All => qb.push(
			" WHERE (o.restricted_at IS NOT NULL
				OR o.id IN (SELECT organization_id FROM abuse_event))",
		),
	};
	if let Some(pattern) = &filters.pattern {
		qb.push(" AND (o.name ILIKE ")
			.push_bind(pattern.clone())
			.push(" ESCAPE '\\' OR o.slug ILIKE ")
			.push_bind(pattern.clone())
			.push(" ESCAPE '\\' OR o.id ILIKE ")
			.push_bind(pattern.clone())
			.push(" ESCAPE '\\')");
	}
}

pub async fn queue_total(db: &PgPool, filters: &QueueFilters) -> sqlx::Result<i64> {
	let mut qb = QueryBuilder::new("SELECT count(*) FROM organization o");
	push_queue_filters(&mut qb, filters);
	qb.build_query_scalar().fetch_one(db).await
}

/// One page of the queue: strongest evidence and latest events first;
/// restricted organizations newest restriction first.
pub async fn queue_page(
	db: &PgPool,
	filters: &QueueFilters,
	since_24h: DateTime<Utc>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<QueueRow>> {
	let mut qb = QueryBuilder::new(
		r#"SELECT o.id AS organization_id, o.name, o.status::text AS status, o.restricted_at,
			o.restricted_by, o.restriction_message, o.restriction_reason,
			e.open_events, e.high_events_24h, e.strong_evidence, e.last_event_at
		FROM organization o
		CROSS JOIN LATERAL (
			SELECT count(*) FILTER (WHERE a.status = 'open') AS open_events,
				count(*) FILTER (WHERE a.severity = 'high' AND a.created_at >= "#,
	);
	qb.push_bind(since_24h).push(
		r#") AS high_events_24h,
				COALESCE(bool_or(a.strong_evidence) FILTER (WHERE a.status <> 'dismissed'), false)
					AS strong_evidence,
				max(a.created_at) AS last_event_at
			FROM abuse_event a WHERE a.organization_id = o.id
		) e"#,
	);
	push_queue_filters(&mut qb, filters);
	qb.push(match filters.status {
		QueueStatus::Restricted => " ORDER BY o.restricted_at DESC, o.id",
		_ => {
			" ORDER BY e.strong_evidence DESC, GREATEST(e.last_event_at, o.restricted_at) DESC NULLS LAST, o.id"
		}
	});
	qb.push(" LIMIT ")
		.push_bind(limit)
		.push(" OFFSET ")
		.push_bind(offset);
	qb.build_query_as().fetch_all(db).await
}

/// `(organization_id, reason, count)` over the last 30 days for `ids`,
/// reasons grouped without their detail, most frequent first.
pub async fn reason_counts(
	db: &PgPool,
	ids: &[String],
	since: DateTime<Utc>,
) -> sqlx::Result<Vec<(String, String, i64)>> {
	sqlx::query_as(
		// `phish:<signal>[:<detail>]` keeps its signal (`phish:credential_form`);
		// other codes group by their first part (`reputation_block:bounce_rate`).
		r#"SELECT a.organization_id,
			CASE WHEN r.reason LIKE 'phish:%'
				THEN 'phish:' || split_part(r.reason, ':', 2)
				ELSE split_part(r.reason, ':', 1) END AS reason,
			count(*) AS n
		FROM abuse_event a, jsonb_array_elements_text(a.reasons) AS r(reason)
		WHERE a.organization_id = ANY($1) AND a.created_at >= $2
		GROUP BY 1, 2
		ORDER BY 1, 3 DESC, 2"#,
	)
	.bind(ids)
	.bind(since)
	.fetch_all(db)
	.await
}

pub async fn queue_stats(
	db: &PgPool,
	midnight: DateTime<Utc>,
	midnight_naive: NaiveDateTime,
) -> sqlx::Result<QueueStats> {
	sqlx::query_as(
		r#"SELECT
			(SELECT count(DISTINCT a.organization_id) FROM abuse_event a
				JOIN organization o ON o.id = a.organization_id
				WHERE a.status = 'open' AND o.restricted_at IS NULL) AS open_orgs,
			(SELECT count(*) FROM organization WHERE restricted_at IS NOT NULL) AS restricted_orgs,
			(SELECT count(*) FROM abuse_event WHERE created_at >= $1) AS events_today,
			(SELECT count(*) FROM admin_audit_log
				WHERE action = 'organization.abuse.restricted' AND actor_user_id IS NULL
					AND created_at >= $2) AS auto_restrictions_today"#,
	)
	.bind(midnight)
	.bind(midnight_naive)
	.fetch_one(db)
	.await
}

// ── Events ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct EventFilters {
	pub organization_id: Option<String>,
	pub status: Option<EventStatus>,
	pub severity: Option<EventSeverity>,
}

fn push_event_filters(qb: &mut QueryBuilder<'_, Postgres>, filters: &EventFilters) {
	qb.push(" WHERE TRUE");
	if let Some(organization_id) = &filters.organization_id {
		qb.push(" AND a.organization_id = ")
			.push_bind(organization_id.clone());
	}
	if let Some(status) = filters.status {
		qb.push(" AND a.status = ").push_bind(status.as_str());
	}
	if let Some(severity) = filters.severity {
		qb.push(" AND a.severity = ").push_bind(severity.as_str());
	}
}

pub async fn count_events(db: &PgPool, filters: &EventFilters) -> sqlx::Result<i64> {
	let mut qb = QueryBuilder::new("SELECT count(*) FROM abuse_event a");
	push_event_filters(&mut qb, filters);
	qb.build_query_scalar().fetch_one(db).await
}

/// Newest first; `id` breaks ties so pages never repeat or skip a row.
pub async fn list_events(
	db: &PgPool,
	filters: &EventFilters,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<AbuseEventItem>> {
	let mut qb = QueryBuilder::new(
		r#"SELECT a.id, a.organization_id, o.name AS organization_name, a.email_log_id, a.source,
			a.severity, a.action, a.strong_evidence, a.reasons, a.evidence, a.from_email,
			a.subject, a.recipient_count, a.urls, a.body_excerpt, a.status, a.reviewed_by,
			a.reviewed_at, a.review_note, a.created_at
		FROM abuse_event a
		LEFT JOIN organization o ON o.id = a.organization_id"#,
	);
	push_event_filters(&mut qb, filters);
	qb.push(" ORDER BY a.created_at DESC, a.id DESC LIMIT ")
		.push_bind(limit)
		.push(" OFFSET ")
		.push_bind(offset);
	qb.build_query_as().fetch_all(db).await
}

// ── Customer ───────────────────────────────────────────────────────────────

/// What a member sees about their organization's restriction.
#[derive(Debug, Clone, FromRow)]
pub struct MemberRestriction {
	pub status: String,
	pub restricted_at: Option<DateTime<Utc>>,
	pub restriction_message: Option<String>,
}

/// The organization's restriction state, only when `user_id` is a member.
pub async fn restriction_for_member(
	db: &PgPool,
	organization_id: &str,
	user_id: &str,
) -> sqlx::Result<Option<MemberRestriction>> {
	sqlx::query_as(
		r#"SELECT o.status::text AS status, o.restricted_at, o.restriction_message
		FROM organization o
		JOIN member m ON m.organization_id = o.id AND m.user_id = $2
		WHERE o.id = $1
		LIMIT 1"#,
	)
	.bind(organization_id)
	.bind(user_id)
	.fetch_optional(db)
	.await
}
