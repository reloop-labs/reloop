//! SQL for sending IPs and warmup reservations (group `sending_ips`):
//! `listOrganizationSendingIps` and `resolveOrgEgress` of
//! `@reloop/db/sending-ip`.

use chrono::NaiveDateTime;
use sqlx::{FromRow, PgConnection, PgExecutor, types::Json};

use super::{
	models::{OrganizationSendingIpRow, WarmupRow},
	warmup::{ProviderCounts, WarmupStatus},
};

/// The plan's `dedicated_ip_count`; `None` without a plan row.
pub async fn dedicated_ip_count<'e>(
	executor: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Option<i32>> {
	sqlx::query_scalar(
		"SELECT dedicated_ip_count FROM organization_plan WHERE organization_id = $1 LIMIT 1",
	)
	.bind(organization_id)
	.fetch_optional(executor)
	.await
}

/// `listOrganizationSendingIps`' items: active assignments, primary first,
/// then oldest first.
pub async fn list_for_organization<'e>(
	executor: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Vec<OrganizationSendingIpRow>> {
	sqlx::query_as(
		r#"SELECT ip.id, ip.address, ip.hostname, osi.is_primary, osi.assigned_at,
			w.id AS warmup_id, w.status::text AS warmup_status,
			w.overflow::text AS warmup_overflow, w.schedule AS warmup_schedule,
			w.started_at AS warmup_started_at, w.completed_at AS warmup_completed_at,
			w.paused_at AS warmup_paused_at,
			w.sent_today_by_provider AS warmup_sent_today_by_provider,
			w.daily_window_start AS warmup_daily_window_start
		FROM organization_sending_ip osi
		JOIN sending_ip ip ON ip.id = osi.sending_ip_id
		JOIN organization o ON o.id = osi.organization_id
		LEFT JOIN ip_warmup w ON w.organization_sending_ip_id = osi.id
		WHERE osi.organization_id = $1 AND osi.unassigned_at IS NULL
		ORDER BY osi.is_primary DESC, osi.assigned_at, osi.id"#,
	)
	.bind(organization_id)
	.fetch_all(executor)
	.await
}

/// The organization's primary active assignment.
#[derive(Debug, Clone, FromRow)]
pub struct PrimaryAssignment {
	pub id: String,
	pub sending_ip_id: String,
}

/// Locks the organization's primary active assignment.
pub async fn lock_primary_assignment(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<PrimaryAssignment>> {
	sqlx::query_as(
		r#"SELECT id, sending_ip_id FROM organization_sending_ip
		WHERE organization_id = $1 AND unassigned_at IS NULL AND is_primary = true
		FOR UPDATE"#,
	)
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

#[derive(Debug, Clone, FromRow)]
pub struct LockedIp {
	pub id: String,
	pub address: String,
	pub hostname: String,
	/// `active`, `disabled` or `retired`.
	pub status: String,
}

pub async fn lock_ip(
	conn: &mut PgConnection,
	sending_ip_id: &str,
) -> sqlx::Result<Option<LockedIp>> {
	sqlx::query_as(
		r#"SELECT id, address, hostname, status::text AS status
		FROM sending_ip WHERE id = $1 FOR UPDATE"#,
	)
	.bind(sending_ip_id)
	.fetch_optional(conn)
	.await
}

#[derive(Debug, Clone, FromRow)]
pub struct LockedWarmup {
	pub id: String,
	#[sqlx(flatten)]
	pub row: WarmupRow,
}

pub async fn lock_warmup(
	conn: &mut PgConnection,
	assignment_id: &str,
) -> sqlx::Result<Option<LockedWarmup>> {
	sqlx::query_as(
		r#"SELECT id, status::text AS status, overflow::text AS overflow, schedule,
			started_at, completed_at, paused_at, sent_today_by_provider, daily_window_start
		FROM ip_warmup WHERE organization_sending_ip_id = $1 FOR UPDATE"#,
	)
	.bind(assignment_id)
	.fetch_optional(conn)
	.await
}

/// Stores a dedicated send's reservation.
pub async fn store_reservation(
	conn: &mut PgConnection,
	warmup_id: &str,
	status: WarmupStatus,
	sent_today_by_provider: &ProviderCounts,
	daily_window_start: NaiveDateTime,
	completed_at: Option<NaiveDateTime>,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE ip_warmup SET status = $2::ip_warmup_status, sent_today_by_provider = $3,
			daily_window_start = $4, completed_at = $5, updated_at = $6
		WHERE id = $1"#,
	)
	.bind(warmup_id)
	.bind(status.as_str())
	.bind(Json(sent_today_by_provider))
	.bind(daily_window_start)
	.bind(completed_at)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// Rolls the daily window over without reserving (a send that left from
/// the shared pool).
pub async fn roll_daily_window(
	conn: &mut PgConnection,
	warmup_id: &str,
	sent_today_by_provider: &ProviderCounts,
	daily_window_start: NaiveDateTime,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE ip_warmup SET sent_today_by_provider = $2, daily_window_start = $3,
			updated_at = $4
		WHERE id = $1"#,
	)
	.bind(warmup_id)
	.bind(Json(sent_today_by_provider))
	.bind(daily_window_start)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}
