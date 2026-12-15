//! Every SQL query the sending-ips routes run (`@reloop/db/sending-ip`).
//! Changes take `&mut PgConnection` so they run inside the handler's audit
//! transaction.

use chrono::NaiveDateTime;
use sqlx::{FromRow, PgConnection, PgExecutor, types::Json};

use super::{
	models::{SendingIpKind, SendingIpRow, SendingIpStatus},
	warmup::{ProviderCounts, WarmupChange, WarmupPhase},
};

/// A sending IP with its active assignment, the organization's name and
/// the assignment's warm-up.
const SELECT_ROW: &str = r#"SELECT ip.id, ip.address, ip.hostname, ip.kind::text AS kind,
	ip.status::text AS status, ip.notes, ip.created_at, ip.updated_at,
	osi.id AS assignment_id, osi.organization_id AS assignment_organization_id,
	o.name AS organization_name, osi.is_primary, osi.assigned_at,
	w.id AS warmup_id, w.status::text AS warmup_status, w.overflow::text AS warmup_overflow,
	w.schedule AS warmup_schedule, w.started_at AS warmup_started_at,
	w.completed_at AS warmup_completed_at, w.paused_at AS warmup_paused_at,
	w.sent_today_by_provider AS warmup_sent_today"#;

const FROM_IP: &str = r#"FROM sending_ip ip
	LEFT JOIN organization_sending_ip osi
		ON osi.sending_ip_id = ip.id AND osi.unassigned_at IS NULL
	LEFT JOIN organization o ON o.id = osi.organization_id
	LEFT JOIN ip_warmup w ON w.organization_sending_ip_id = osi.id"#;

/// `$1` kind, `$2` status, `$3` escaped `ILIKE` pattern, `$4` assigned
/// (each NULL for any).
const LIST_FILTER: &str = r#"($1::text IS NULL OR ip.kind::text = $1)
	AND ($2::text IS NULL OR ip.status::text = $2)
	AND ($3::text IS NULL OR ip.address ILIKE $3 ESCAPE '\' OR ip.hostname ILIKE $3 ESCAPE '\')
	AND ($4::boolean IS NULL OR (osi.id IS NOT NULL) = $4)"#;

pub struct ListFilters<'a> {
	pub kind: Option<SendingIpKind>,
	pub status: Option<SendingIpStatus>,
	pub pattern: Option<&'a str>,
	pub assigned: Option<bool>,
}

pub async fn count<'e>(
	executor: impl PgExecutor<'e>,
	filters: &ListFilters<'_>,
) -> sqlx::Result<i64> {
	sqlx::query_scalar(&format!("SELECT count(*) {FROM_IP} WHERE {LIST_FILTER}"))
		.bind(filters.kind.map(SendingIpKind::as_str))
		.bind(filters.status.map(SendingIpStatus::as_str))
		.bind(filters.pattern)
		.bind(filters.assigned)
		.fetch_one(executor)
		.await
}

pub async fn list<'e>(
	executor: impl PgExecutor<'e>,
	filters: &ListFilters<'_>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<SendingIpRow>> {
	sqlx::query_as(&format!(
		"{SELECT_ROW} {FROM_IP} WHERE {LIST_FILTER} ORDER BY ip.created_at DESC, ip.id LIMIT $5 OFFSET $6"
	))
	.bind(filters.kind.map(SendingIpKind::as_str))
	.bind(filters.status.map(SendingIpStatus::as_str))
	.bind(filters.pattern)
	.bind(filters.assigned)
	.bind(limit)
	.bind(offset)
	.fetch_all(executor)
	.await
}

/// `getSendingIp`.
pub async fn get<'e>(
	executor: impl PgExecutor<'e>,
	sending_ip_id: &str,
) -> sqlx::Result<Option<SendingIpRow>> {
	sqlx::query_as(&format!("{SELECT_ROW} {FROM_IP} WHERE ip.id = $1 LIMIT 1"))
		.bind(sending_ip_id)
		.fetch_optional(executor)
		.await
}

/// `listOrganizationSendingIps`: active assignments, primary first.
pub async fn list_for_organization<'e>(
	executor: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Vec<SendingIpRow>> {
	sqlx::query_as(&format!(
		r#"{SELECT_ROW}
		FROM organization_sending_ip osi
		JOIN sending_ip ip ON ip.id = osi.sending_ip_id
		JOIN organization o ON o.id = osi.organization_id
		LEFT JOIN ip_warmup w ON w.organization_sending_ip_id = osi.id
		WHERE osi.organization_id = $1 AND osi.unassigned_at IS NULL
		ORDER BY osi.is_primary DESC, osi.assigned_at, osi.id"#
	))
	.bind(organization_id)
	.fetch_all(executor)
	.await
}

/// The plan's `dedicated_ip_count`, `None` without a plan row.
pub async fn dedicated_ip_count<'e>(
	executor: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Option<i32>> {
	sqlx::query_scalar(
		"SELECT dedicated_ip_count FROM organization_plan WHERE organization_id = $1",
	)
	.bind(organization_id)
	.fetch_optional(executor)
	.await
}

pub async fn address_exists(conn: &mut PgConnection, address: &str) -> sqlx::Result<bool> {
	sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM sending_ip WHERE address = $1)")
		.bind(address)
		.fetch_one(conn)
		.await
}

/// Inserts a sending IP (status `active`) and returns its id.
pub async fn insert(
	conn: &mut PgConnection,
	address: &str,
	hostname: &str,
	kind: SendingIpKind,
	notes: Option<&str>,
	now: NaiveDateTime,
) -> sqlx::Result<String> {
	sqlx::query_scalar(
		r#"INSERT INTO sending_ip (id, address, hostname, kind, status, notes, created_at, updated_at)
		VALUES ($1, $2, $3, $4::sending_ip_kind, 'active', $5, $6, $6)
		RETURNING id"#,
	)
	.bind(format!("sip_{}", cuid2::create_id()))
	.bind(address)
	.bind(hostname)
	.bind(kind.as_str())
	.bind(notes)
	.bind(now)
	.fetch_one(conn)
	.await
}

#[derive(Debug, Clone, FromRow)]
pub struct LockedIp {
	pub hostname: String,
	pub kind: String,
	pub status: String,
	pub notes: Option<String>,
}

pub async fn lock_ip(
	conn: &mut PgConnection,
	sending_ip_id: &str,
) -> sqlx::Result<Option<LockedIp>> {
	sqlx::query_as(
		r#"SELECT hostname, kind::text AS kind, status::text AS status, notes
		FROM sending_ip WHERE id = $1 FOR UPDATE"#,
	)
	.bind(sending_ip_id)
	.fetch_optional(conn)
	.await
}

pub async fn update_ip(
	conn: &mut PgConnection,
	sending_ip_id: &str,
	hostname: &str,
	kind: &str,
	status: &str,
	notes: Option<&str>,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE sending_ip SET hostname = $2, kind = $3::sending_ip_kind,
			status = $4::sending_ip_status, notes = $5, updated_at = $6
		WHERE id = $1"#,
	)
	.bind(sending_ip_id)
	.bind(hostname)
	.bind(kind)
	.bind(status)
	.bind(notes)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

#[derive(Debug, Clone, FromRow)]
pub struct ActiveAssignment {
	pub id: String,
	pub organization_id: String,
	pub is_primary: bool,
}

/// The IP's active assignment, locked when `lock` is set.
pub async fn active_assignment(
	conn: &mut PgConnection,
	sending_ip_id: &str,
	lock: bool,
) -> sqlx::Result<Option<ActiveAssignment>> {
	let sql = format!(
		r#"SELECT id, organization_id, is_primary FROM organization_sending_ip
		WHERE sending_ip_id = $1 AND unassigned_at IS NULL
		LIMIT 1 {}"#,
		if lock { "FOR UPDATE" } else { "" }
	);
	sqlx::query_as(&sql)
		.bind(sending_ip_id)
		.fetch_optional(conn)
		.await
}

pub async fn ip_exists(conn: &mut PgConnection, sending_ip_id: &str) -> sqlx::Result<bool> {
	sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM sending_ip WHERE id = $1)")
		.bind(sending_ip_id)
		.fetch_one(conn)
		.await
}

/// Locks the organization row so concurrent assignments to it are checked
/// against the entitlement one at a time. `false` when it does not exist.
pub async fn lock_organization(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<bool> {
	let found: Option<i32> =
		sqlx::query_scalar("SELECT 1 FROM organization WHERE id = $1 FOR NO KEY UPDATE")
			.bind(organization_id)
			.fetch_optional(conn)
			.await?;
	Ok(found.is_some())
}

pub async fn org_active_assignment_count(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<i64> {
	sqlx::query_scalar(
		r#"SELECT count(*) FROM organization_sending_ip
		WHERE organization_id = $1 AND unassigned_at IS NULL"#,
	)
	.bind(organization_id)
	.fetch_one(conn)
	.await
}

pub async fn clear_primary(
	conn: &mut PgConnection,
	organization_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE organization_sending_ip SET is_primary = false, updated_at = $2
		WHERE organization_id = $1 AND unassigned_at IS NULL AND is_primary = true"#,
	)
	.bind(organization_id)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

pub struct NewAssignment<'a> {
	pub organization_id: &'a str,
	pub sending_ip_id: &'a str,
	pub assigned_by_user_id: &'a str,
	pub is_primary: bool,
	pub start_warmup: bool,
	pub overflow: &'a str,
	pub schedule: &'a [WarmupPhase],
	pub now: NaiveDateTime,
}

/// Inserts the assignment and its warm-up; returns their ids.
pub async fn insert_assignment(
	conn: &mut PgConnection,
	new: &NewAssignment<'_>,
) -> sqlx::Result<(String, String)> {
	let assignment_id: String = sqlx::query_scalar(
		r#"INSERT INTO organization_sending_ip
			(id, organization_id, sending_ip_id, assigned_by_user_id, is_primary,
			 assigned_at, created_at, updated_at)
		VALUES ($1, $2, $3, $4, $5, $6, $6, $6)
		RETURNING id"#,
	)
	.bind(format!("osi_{}", cuid2::create_id()))
	.bind(new.organization_id)
	.bind(new.sending_ip_id)
	.bind(new.assigned_by_user_id)
	.bind(new.is_primary)
	.bind(new.now)
	.fetch_one(&mut *conn)
	.await?;
	let warmup_id: String = sqlx::query_scalar(
		r#"INSERT INTO ip_warmup
			(id, organization_sending_ip_id, sending_ip_id, organization_id, status, overflow,
			 schedule, started_at, sent_today_by_provider, daily_window_start, created_at, updated_at)
		VALUES ($1, $2, $3, $4, $5::ip_warmup_status, $6::ip_warmup_overflow,
			$7, $8, $9, $10, $10, $10)
		RETURNING id"#,
	)
	.bind(format!("ipw_{}", cuid2::create_id()))
	.bind(&assignment_id)
	.bind(new.sending_ip_id)
	.bind(new.organization_id)
	.bind(if new.start_warmup {
		"active"
	} else {
		"pending"
	})
	.bind(new.overflow)
	.bind(Json(new.schedule))
	.bind(new.start_warmup.then_some(new.now))
	.bind(Json(ProviderCounts::default()))
	.bind(new.now)
	.fetch_one(conn)
	.await?;
	Ok((assignment_id, warmup_id))
}

/// Ends the assignment, aborts an unfinished warm-up and, when it was the
/// primary, promotes the organization's oldest remaining assignment.
pub async fn end_assignment(
	conn: &mut PgConnection,
	assignment: &ActiveAssignment,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE organization_sending_ip SET unassigned_at = $2, is_primary = false, updated_at = $2
		WHERE id = $1"#,
	)
	.bind(&assignment.id)
	.bind(now)
	.execute(&mut *conn)
	.await?;
	sqlx::query(
		r#"UPDATE ip_warmup SET status = 'aborted', updated_at = $2
		WHERE organization_sending_ip_id = $1 AND status IN ('pending', 'active', 'paused')"#,
	)
	.bind(&assignment.id)
	.bind(now)
	.execute(&mut *conn)
	.await?;
	if assignment.is_primary {
		sqlx::query(
			r#"UPDATE organization_sending_ip SET is_primary = true, updated_at = $2
			WHERE id = (
				SELECT id FROM organization_sending_ip
				WHERE organization_id = $1 AND unassigned_at IS NULL
				ORDER BY assigned_at, id
				LIMIT 1
			)"#,
		)
		.bind(&assignment.organization_id)
		.bind(now)
		.execute(conn)
		.await?;
	}
	Ok(())
}

#[derive(Debug, Clone, FromRow)]
pub struct LockedWarmup {
	pub id: String,
	pub status: String,
	pub started_at: Option<NaiveDateTime>,
	pub completed_at: Option<NaiveDateTime>,
	pub paused_at: Option<NaiveDateTime>,
}

pub async fn lock_warmup(
	conn: &mut PgConnection,
	assignment_id: &str,
) -> sqlx::Result<Option<LockedWarmup>> {
	sqlx::query_as(
		r#"SELECT id, status::text AS status, started_at, completed_at, paused_at
		FROM ip_warmup WHERE organization_sending_ip_id = $1 FOR UPDATE"#,
	)
	.bind(assignment_id)
	.fetch_optional(conn)
	.await
}

pub async fn apply_warmup_change(
	conn: &mut PgConnection,
	warmup_id: &str,
	change: &WarmupChange,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE ip_warmup SET
			status = $2::ip_warmup_status, started_at = $3, completed_at = $4, paused_at = $5,
			sent_today_by_provider = CASE WHEN $6 THEN $7 ELSE sent_today_by_provider END,
			daily_window_start = CASE WHEN $6 THEN $8 ELSE daily_window_start END,
			updated_at = $8
		WHERE id = $1"#,
	)
	.bind(warmup_id)
	.bind(change.status)
	.bind(change.started_at)
	.bind(change.completed_at)
	.bind(change.paused_at)
	.bind(change.reset_counts)
	.bind(Json(ProviderCounts::default()))
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

#[derive(Debug, Clone, FromRow)]
pub struct Owner {
	pub id: String,
	pub name: String,
	pub email: String,
}

/// The organization's owner (the first `owner` member).
pub async fn owner<'e>(
	executor: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Option<Owner>> {
	sqlx::query_as(
		r#"SELECT u.id, u.name, u.email FROM member m
		JOIN "user" u ON u.id = m.user_id
		WHERE m.organization_id = $1 AND m.role = 'owner'
		ORDER BY m.created_at, m.id
		LIMIT 1"#,
	)
	.bind(organization_id)
	.fetch_optional(executor)
	.await
}
