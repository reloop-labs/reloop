//! Every SQL query the overview routes run.

use chrono::NaiveDateTime;
use sqlx::PgPool;

use super::models::{AnalyticsTotals, RecentAuditItem, RecentDomain, TopOrganization};

/// The KPI counts of `GET /v1/overview`, read in one round trip.
#[derive(Debug, Default, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct OverviewCounts {
	pub users: i64,
	pub orgs_total: i64,
	pub orgs_active: i64,
	pub orgs_suspended: i64,
	pub domains_total: i64,
	pub domains_active: i64,
	pub domains_failed: i64,
	pub domains_suspended: i64,
	pub emails_sent_today: i64,
	pub emails_bounced_today: i64,
	pub emails_failed_today: i64,
	pub credits_remaining: i64,
	pub open_support: i64,
	pub support_unread: i64,
	pub low_credit_orgs: i64,
}

pub async fn overview_counts(
	db: &PgPool,
	start_of_day: NaiveDateTime,
) -> sqlx::Result<OverviewCounts> {
	sqlx::query_as(
		r#"SELECT
			(SELECT count(*) FROM "user") AS users,
			(SELECT count(*) FROM organization) AS orgs_total,
			(SELECT count(*) FROM organization WHERE status = 'active') AS orgs_active,
			(SELECT count(*) FROM organization WHERE status = 'suspended') AS orgs_suspended,
			(SELECT count(*) FROM domain WHERE deleted_at IS NULL) AS domains_total,
			(SELECT count(*) FROM domain WHERE status = 'active' AND deleted_at IS NULL) AS domains_active,
			(SELECT count(*) FROM domain WHERE status = 'failed' AND deleted_at IS NULL) AS domains_failed,
			(SELECT count(*) FROM domain WHERE status = 'suspended' AND deleted_at IS NULL) AS domains_suspended,
			e.emails_sent_today, e.emails_bounced_today, e.emails_failed_today,
			(SELECT coalesce(sum(credits_remaining), 0)::bigint FROM organization_credits) AS credits_remaining,
			(SELECT count(*) FROM support_conversation WHERE status = 'open') AS open_support,
			(SELECT count(*) FROM support_message m
				JOIN support_conversation c ON c.id = m.conversation_id
				WHERE c.status = 'open'
				  AND m.sender_role = 'user'
				  AND (c.admin_last_read_at IS NULL OR m.created_at > c.admin_last_read_at)
			) AS support_unread,
			(SELECT count(*) FROM organization_credits oc
				JOIN organization o ON o.id = oc.organization_id
				WHERE o.status = 'active' AND oc.credits_remaining <= 100
			) AS low_credit_orgs
		FROM (
			SELECT count(*) AS emails_sent_today,
				count(*) FILTER (WHERE status = 'bounced') AS emails_bounced_today,
				count(*) FILTER (WHERE status = 'failed') AS emails_failed_today
			FROM email_log WHERE created_at >= $1
		) e"#,
	)
	.bind(start_of_day)
	.fetch_one(db)
	.await
}

pub async fn recent_audit(db: &PgPool) -> sqlx::Result<Vec<RecentAuditItem>> {
	sqlx::query_as(
		r#"SELECT a.id, a.actor_user_id, u.email AS actor_email, u.name AS actor_name,
			a.action, a.resource_type, a.resource_id, a.organization_id, a.created_at
		FROM admin_audit_log a
		LEFT JOIN "user" u ON u.id = a.actor_user_id
		ORDER BY a.created_at DESC
		LIMIT 8"#,
	)
	.fetch_all(db)
	.await
}

/// The `email_log` outcome buckets the console charts.
const EMAIL_OUTCOME: &str = "CASE
	WHEN status IN ('sent', 'delivered') THEN 'delivered'
	WHEN status = 'bounced' THEN 'bounced'
	WHEN status = 'failed' THEN 'failed'
	ELSE 'other' END";

/// `(day, outcome, count)` for emails created in `[from, to)`.
pub async fn email_outcomes_by_day(
	db: &PgPool,
	from: NaiveDateTime,
	to: NaiveDateTime,
) -> sqlx::Result<Vec<(String, String, i64)>> {
	sqlx::query_as(&format!(
		"SELECT to_char(date_trunc('day', created_at), 'YYYY-MM-DD') AS day, {EMAIL_OUTCOME} AS outcome, count(*)
		FROM email_log WHERE created_at >= $1 AND created_at < $2
		GROUP BY 1, 2"
	))
	.bind(from)
	.bind(to)
	.fetch_all(db)
	.await
}

/// Tables whose rows the analytics count by creation day.
#[derive(Debug, Clone, Copy)]
pub enum Created {
	Users,
	Organizations,
	Domains,
}

impl Created {
	fn table(self) -> &'static str {
		match self {
			Self::Users => "\"user\"",
			Self::Organizations => "organization",
			Self::Domains => "domain",
		}
	}
}

/// `(day, count)` of rows created in `[from, to)`.
pub async fn created_by_day(
	db: &PgPool,
	table: Created,
	from: NaiveDateTime,
	to: NaiveDateTime,
) -> sqlx::Result<Vec<(String, i64)>> {
	sqlx::query_as(&format!(
		"SELECT to_char(date_trunc('day', created_at), 'YYYY-MM-DD') AS day, count(*)
		FROM {} WHERE created_at >= $1 AND created_at < $2 GROUP BY 1",
		table.table()
	))
	.bind(from)
	.bind(to)
	.fetch_all(db)
	.await
}

/// Totals for `[from, to)`.
pub async fn period_totals(
	db: &PgPool,
	from: NaiveDateTime,
	to: NaiveDateTime,
) -> sqlx::Result<AnalyticsTotals> {
	sqlx::query_as(
		r#"SELECT e.emails, e.delivered, e.bounced, e.failed,
			(SELECT count(*) FROM "user" WHERE created_at >= $1 AND created_at < $2) AS users,
			(SELECT count(*) FROM organization WHERE created_at >= $1 AND created_at < $2) AS organizations,
			(SELECT count(*) FROM domain WHERE created_at >= $1 AND created_at < $2) AS domains
		FROM (
			SELECT count(*) AS emails,
				count(*) FILTER (WHERE status IN ('sent', 'delivered')) AS delivered,
				count(*) FILTER (WHERE status = 'bounced') AS bounced,
				count(*) FILTER (WHERE status = 'failed') AS failed
			FROM email_log WHERE created_at >= $1 AND created_at < $2
		) e"#,
	)
	.bind(from)
	.bind(to)
	.fetch_one(db)
	.await
}

/// `(status, count)` of live domains.
pub async fn domain_status_counts(db: &PgPool) -> sqlx::Result<Vec<(String, i64)>> {
	sqlx::query_as(
		"SELECT status::text, count(*) FROM domain WHERE deleted_at IS NULL GROUP BY status",
	)
	.fetch_all(db)
	.await
}

pub async fn recent_domains(db: &PgPool) -> sqlx::Result<Vec<RecentDomain>> {
	sqlx::query_as(
		r#"SELECT d.id, d.domain, d.status::text AS status, d.organization_id,
			o.name AS organization_name, d.created_at
		FROM domain d
		LEFT JOIN organization o ON o.id = d.organization_id
		WHERE d.deleted_at IS NULL
		ORDER BY d.created_at DESC
		LIMIT 8"#,
	)
	.fetch_all(db)
	.await
}

pub async fn top_organizations(
	db: &PgPool,
	from: NaiveDateTime,
	to: NaiveDateTime,
) -> sqlx::Result<Vec<TopOrganization>> {
	sqlx::query_as(
		r#"SELECT e.organization_id, o.name AS organization_name,
			count(*) AS total,
			count(*) FILTER (WHERE e.status IN ('sent', 'delivered')) AS delivered,
			count(*) FILTER (WHERE e.status = 'bounced') AS bounced,
			count(*) FILTER (WHERE e.status = 'failed') AS failed
		FROM email_log e
		LEFT JOIN organization o ON o.id = e.organization_id
		WHERE e.created_at >= $1 AND e.created_at < $2
		GROUP BY e.organization_id, o.name
		ORDER BY count(*) DESC
		LIMIT 6"#,
	)
	.bind(from)
	.bind(to)
	.fetch_all(db)
	.await
}
