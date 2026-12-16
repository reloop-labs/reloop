//! Every SQL query the overview routes run.

use chrono::NaiveDateTime;
use sqlx::PgPool;

use sqlx::types::Json;

use super::models::{
	AnalyticsTotals, FlaggedOrganization, RecentAuditItem, RecentDomain, TopOrganization,
};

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
		r#"SELECT a.id, COALESCE(a.actor_user_id, 'system') AS actor_user_id, u.email AS actor_email, u.name AS actor_name,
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

// ─── GET /v1/overview/metrics ────────────────────────────────────────────────

/// The time bounds every metrics query reads. `previous_from < from < to`;
/// the comparison range is `[previous_from, from)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetricsWindow {
	pub previous_from: NaiveDateTime,
	pub from: NaiveDateTime,
	pub to: NaiveDateTime,
}

/// The abuse thresholds of `flaggedOrgs`.
pub const FLAG_MIN_SENT: i64 = 100;
pub const FLAG_BOUNCE_RATE: f64 = 0.05;
pub const FLAG_COMPLAINT_RATE: f64 = 0.001;
/// How many flagged organizations the response lists.
pub const FLAGGED_TOP_LIMIT: i64 = 10;

/// Per-range `email_log` totals, the flagged organizations, the active
/// senders and first sends of new organizations, from one range scan of
/// `email_log_idx_created_at` grouped by organization.
#[derive(Debug, Default, Clone, PartialEq, sqlx::FromRow)]
pub struct EmailTotals {
	pub sent: i64,
	pub delivered: i64,
	pub bounced: i64,
	pub complained: i64,
	pub failed: i64,
	pub sent_previous: i64,
	pub delivered_previous: i64,
	pub bounced_previous: i64,
	pub complained_previous: i64,
	pub failed_previous: i64,
	pub flagged: i64,
	pub flagged_previous: i64,
	pub active_senders: i64,
	pub active_senders_previous: i64,
	/// Organizations created in the range (previous range) whose first
	/// email came within 24 hours. Every email of such an organization is
	/// inside the scan, so `min(created_at)` per organization is its first.
	pub first_send_24h: i64,
	pub first_send_24h_previous: i64,
	pub flagged_top: Json<Vec<FlaggedOrganization>>,
}

/// `$1` scan start (the earlier of `previous_from` and `to - 14 days`),
/// `$2` previous_from, `$3` from, `$4` to, `$5` `to - 7 days`, `$6`
/// `to - 14 days`, `$7` minimum sends, `$8` bounce and `$9` complaint
/// thresholds, `$10` how many flagged organizations to list.
const EMAIL_TOTALS_SQL: &str = r#"WITH per_org AS (
	SELECT organization_id,
		count(*) FILTER (WHERE created_at >= $3) AS sent,
		count(*) FILTER (WHERE created_at >= $3 AND status = 'delivered') AS delivered,
		count(*) FILTER (WHERE created_at >= $3 AND status = 'bounced') AS bounced,
		count(*) FILTER (WHERE created_at >= $3 AND status = 'spam') AS complained,
		count(*) FILTER (WHERE created_at >= $3 AND status = 'failed') AS failed,
		count(*) FILTER (WHERE created_at >= $2 AND created_at < $3) AS p_sent,
		count(*) FILTER (WHERE created_at >= $2 AND created_at < $3 AND status = 'delivered') AS p_delivered,
		count(*) FILTER (WHERE created_at >= $2 AND created_at < $3 AND status = 'bounced') AS p_bounced,
		count(*) FILTER (WHERE created_at >= $2 AND created_at < $3 AND status = 'spam') AS p_complained,
		count(*) FILTER (WHERE created_at >= $2 AND created_at < $3 AND status = 'failed') AS p_failed,
		count(*) FILTER (WHERE created_at >= $5) AS sent_7d,
		count(*) FILTER (WHERE created_at >= $6 AND created_at < $5) AS sent_prev_7d,
		min(created_at) AS first_at
	FROM email_log
	WHERE created_at >= $1 AND created_at < $4
	GROUP BY organization_id
)
SELECT
	coalesce(sum(sent), 0)::bigint AS sent,
	coalesce(sum(delivered), 0)::bigint AS delivered,
	coalesce(sum(bounced), 0)::bigint AS bounced,
	coalesce(sum(complained), 0)::bigint AS complained,
	coalesce(sum(failed), 0)::bigint AS failed,
	coalesce(sum(p_sent), 0)::bigint AS sent_previous,
	coalesce(sum(p_delivered), 0)::bigint AS delivered_previous,
	coalesce(sum(p_bounced), 0)::bigint AS bounced_previous,
	coalesce(sum(p_complained), 0)::bigint AS complained_previous,
	coalesce(sum(p_failed), 0)::bigint AS failed_previous,
	count(*) FILTER (WHERE sent >= $7
		AND (bounced::float8 > sent * $8 OR complained::float8 > sent * $9)) AS flagged,
	count(*) FILTER (WHERE p_sent >= $7
		AND (p_bounced::float8 > p_sent * $8 OR p_complained::float8 > p_sent * $9)) AS flagged_previous,
	count(*) FILTER (WHERE sent_7d > 0) AS active_senders,
	count(*) FILTER (WHERE sent_prev_7d > 0) AS active_senders_previous,
	(SELECT count(*) FROM organization o JOIN per_org p ON p.organization_id = o.id
		WHERE o.created_at >= $3 AND o.created_at < $4
			AND p.first_at < o.created_at + interval '24 hours') AS first_send_24h,
	(SELECT count(*) FROM organization o JOIN per_org p ON p.organization_id = o.id
		WHERE o.created_at >= $2 AND o.created_at < $3
			AND p.first_at < o.created_at + interval '24 hours') AS first_send_24h_previous,
	(SELECT coalesce(jsonb_agg(jsonb_build_object(
			'organizationId', t.organization_id, 'name', t.name, 'sent', t.sent,
			'bounceRate', t.bounce_rate, 'complaintRate', t.complaint_rate
		) ORDER BY t.severity DESC, t.sent DESC, t.organization_id), '[]'::jsonb)
	FROM (
		SELECT p.organization_id, o.name, p.sent,
			p.bounced::float8 / p.sent AS bounce_rate,
			p.complained::float8 / p.sent AS complaint_rate,
			greatest(p.bounced::float8 / p.sent / $8, p.complained::float8 / p.sent / $9) AS severity
		FROM per_org p
		JOIN organization o ON o.id = p.organization_id
		WHERE p.sent >= $7
			AND (p.bounced::float8 > p.sent * $8 OR p.complained::float8 > p.sent * $9)
		ORDER BY severity DESC, p.sent DESC, p.organization_id
		LIMIT $10
	) t) AS flagged_top
FROM per_org"#;

pub async fn email_totals(
	db: &PgPool,
	w: MetricsWindow,
	sent_7d_from: NaiveDateTime,
	sent_prev_7d_from: NaiveDateTime,
) -> sqlx::Result<EmailTotals> {
	sqlx::query_as(EMAIL_TOTALS_SQL)
		.bind(w.previous_from.min(sent_prev_7d_from))
		.bind(w.previous_from)
		.bind(w.from)
		.bind(w.to)
		.bind(sent_7d_from)
		.bind(sent_prev_7d_from)
		.bind(FLAG_MIN_SENT)
		.bind(FLAG_BOUNCE_RATE)
		.bind(FLAG_COMPLAINT_RATE)
		.bind(FLAGGED_TOP_LIMIT)
		.fetch_one(db)
		.await
}

/// Deferred emails per range and the live send-pipeline health.
#[derive(Debug, Default, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct DeliveryHealth {
	pub deferred: i64,
	pub deferred_previous: i64,
	pub failed_injects_last_hour: i64,
	pub failed_injects_today: i64,
	pub outcome_unknown_pending: i64,
	pub stuck_pending: i64,
}

/// `$1` previous_from, `$2` from, `$3` to, `$4` an hour before `to`, `$5`
/// UTC midnight of `to`, `$6` the stuck cutoff (15 minutes before `to`).
///
/// A deferral is logged after its email, so events before `$1` cannot
/// belong to an email of either range. Pending rows are read through
/// `email_log_idx_status` (few rows are `pending`).
const DELIVERY_HEALTH_SQL: &str = r#"SELECT d.deferred, d.deferred_previous,
	f.last_hour AS failed_injects_last_hour, f.today AS failed_injects_today,
	p.outcome_unknown AS outcome_unknown_pending, p.stuck AS stuck_pending
FROM (
	SELECT count(DISTINCT e.id) FILTER (WHERE e.created_at >= $2) AS deferred,
		count(DISTINCT e.id) FILTER (WHERE e.created_at < $2) AS deferred_previous
	FROM email_event ev
	JOIN email_log e ON e.id = ev.email_log_id
	WHERE ev.type = 'deferred' AND ev.created_at >= $1
		AND e.created_at >= $1 AND e.created_at < $3
) d, (
	SELECT count(*) FILTER (WHERE created_at >= $4) AS last_hour,
		count(*) FILTER (WHERE created_at >= $5) AS today
	FROM email_log
	WHERE status = 'failed' AND created_at >= least($4, $5) AND created_at < $3
		AND error_message LIKE 'Failed to transmit email%'
) f, (
	SELECT count(*) FILTER (WHERE error_message LIKE 'outcome\_unknown:%' ESCAPE '\') AS outcome_unknown,
		count(*) FILTER (WHERE created_at < $6 AND NOT EXISTS (
			SELECT 1 FROM email_event ev WHERE ev.email_log_id = email_log.id
		)) AS stuck
	FROM email_log
	WHERE status = 'pending'
) p"#;

pub async fn delivery_health(
	db: &PgPool,
	w: MetricsWindow,
	hour_ago: NaiveDateTime,
	day_start: NaiveDateTime,
	stuck_before: NaiveDateTime,
) -> sqlx::Result<DeliveryHealth> {
	sqlx::query_as(DELIVERY_HEALTH_SQL)
		.bind(w.previous_from)
		.bind(w.from)
		.bind(w.to)
		.bind(hour_ago)
		.bind(day_start)
		.bind(stuck_before)
		.fetch_one(db)
		.await
}

#[derive(Debug, Default, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct AbuseCounts {
	pub suspect_users: i64,
	pub suspect_orgs: i64,
	pub auto_paused_senders: i64,
	pub blocked_domains: i64,
	pub suspended_orgs: i64,
	pub pauses: i64,
	pub pauses_previous: i64,
}

/// `$1` previous_from, `$2` from, `$3` to (also "now" for active pauses).
/// "Open" suspects match the suspects list's `active` filter.
const ABUSE_COUNTS_SQL: &str = r#"SELECT
	(SELECT count(*) FROM "user" WHERE is_suspect AND banned IS NOT TRUE) AS suspect_users,
	(SELECT count(*) FROM organization WHERE is_suspect AND status <> 'suspended') AS suspect_orgs,
	(SELECT count(DISTINCT organization_id) FROM org_sending_block
		WHERE released_at IS NULL AND expires_at > $3) AS auto_paused_senders,
	(SELECT count(*) FROM domain d
		WHERE d.deleted_at IS NULL AND (
			d.sending_blocked_at IS NOT NULL
			OR d.status = 'suspended'
			OR d.id IN (SELECT domain_id FROM org_sending_block
				WHERE domain_id IS NOT NULL AND released_at IS NULL AND expires_at > $3)
		)) AS blocked_domains,
	(SELECT count(*) FROM organization WHERE status = 'suspended') AS suspended_orgs,
	b.pauses, b.pauses_previous
FROM (
	SELECT count(*) FILTER (WHERE blocked_at >= $2) AS pauses,
		count(*) FILTER (WHERE blocked_at < $2) AS pauses_previous
	FROM org_sending_block
	WHERE blocked_at >= $1 AND blocked_at < $3
) b"#;

pub async fn abuse_counts(db: &PgPool, w: MetricsWindow) -> sqlx::Result<AbuseCounts> {
	sqlx::query_as(ABUSE_COUNTS_SQL)
		.bind(w.previous_from)
		.bind(w.from)
		.bind(w.to)
		.fetch_one(db)
		.await
}

#[derive(Debug, Default, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct GrowthCounts {
	pub signups: i64,
	pub signups_previous: i64,
	pub new_orgs: i64,
	pub new_orgs_previous: i64,
	pub verified: i64,
	pub verified_previous: i64,
}

/// `$1` previous_from, `$2` from, `$3` to. The cohort is the organizations
/// created in either range; each probes `domain` by organization once
/// (`EXISTS` stops at the first row). `user` and `organization` have no
/// `created_at` index; both are small next to `email_log`.
const GROWTH_COUNTS_SQL: &str = r#"WITH cohort AS (
	SELECT o.created_at >= $2 AS is_current,
		EXISTS (
			SELECT 1 FROM domain d WHERE d.organization_id = o.id
				AND (d.status = 'active' OR d.last_verified_at IS NOT NULL)
		) AS verified
	FROM organization o
	WHERE o.created_at >= $1 AND o.created_at < $3
)
SELECT u.signups, u.signups_previous,
	count(*) FILTER (WHERE c.is_current) AS new_orgs,
	count(*) FILTER (WHERE NOT c.is_current) AS new_orgs_previous,
	count(*) FILTER (WHERE c.is_current AND c.verified) AS verified,
	count(*) FILTER (WHERE NOT c.is_current AND c.verified) AS verified_previous
FROM (
	SELECT count(*) FILTER (WHERE created_at >= $2) AS signups,
		count(*) FILTER (WHERE created_at < $2) AS signups_previous
	FROM "user" WHERE created_at >= $1 AND created_at < $3
) u
LEFT JOIN cohort c ON true
GROUP BY u.signups, u.signups_previous"#;

pub async fn growth_counts(db: &PgPool, w: MetricsWindow) -> sqlx::Result<GrowthCounts> {
	sqlx::query_as(GROWTH_COUNTS_SQL)
		.bind(w.previous_from)
		.bind(w.from)
		.bind(w.to)
		.fetch_one(db)
		.await
}

#[derive(Debug, Default, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct BillingCounts {
	pub paying_orgs: i64,
	pub plan_mix: Json<Vec<(String, i64)>>,
	pub credits_used: i64,
	pub credits_used_previous: i64,
	pub prepaid_purchased: i64,
	pub prepaid_purchased_previous: i64,
}

/// `$1` previous_from, `$2` from, `$3` to.
///
/// `credit_ledger` has no index leading with `created_at`, so the ledger is
/// read per organization through `ledger_org_created_idx`
/// (`organization_id, created_at`): only rows in the two ranges are
/// touched (the aggregate inside the `LATERAL` keeps Postgres from
/// flattening it into a scan of the whole ledger). Usage is the negated `email_sent` / `email_received` deltas;
/// prepaid packs are `credit_purchased` rows that carry a Polar order id
/// (plan quotas are logged as `credit_purchased` too, without one).
const BILLING_COUNTS_SQL: &str = r#"SELECT
	(SELECT count(*) FROM organization_plan p
		JOIN organization_subscription s ON s.organization_id = p.organization_id
		WHERE p.plan_id IN ('individual', 'startup', 'enterprise') AND s.status = 'active'
	) AS paying_orgs,
	(SELECT coalesce(jsonb_agg(jsonb_build_array(m.plan, m.n)), '[]'::jsonb) FROM (
		SELECT coalesce(p.plan_id::text, 'free') AS plan, count(*) AS n
		FROM organization o
		LEFT JOIN organization_plan p ON p.organization_id = o.id
		GROUP BY 1
	) m) AS plan_mix,
	coalesce(sum(l.used), 0)::bigint AS credits_used,
	coalesce(sum(l.used_previous), 0)::bigint AS credits_used_previous,
	coalesce(sum(l.purchased), 0)::bigint AS prepaid_purchased,
	coalesce(sum(l.purchased_previous), 0)::bigint AS prepaid_purchased_previous
FROM organization o
CROSS JOIN LATERAL (
	SELECT
		sum(-delta) FILTER (WHERE created_at >= $2
			AND entry_type IN ('email_sent', 'email_received')) AS used,
		sum(-delta) FILTER (WHERE created_at < $2
			AND entry_type IN ('email_sent', 'email_received')) AS used_previous,
		sum(delta) FILTER (WHERE created_at >= $2
			AND entry_type = 'credit_purchased' AND reference_id IS NOT NULL) AS purchased,
		sum(delta) FILTER (WHERE created_at < $2
			AND entry_type = 'credit_purchased' AND reference_id IS NOT NULL) AS purchased_previous
	FROM credit_ledger
	WHERE organization_id = o.id AND created_at >= $1 AND created_at < $3
) l"#;

pub async fn billing_counts(db: &PgPool, w: MetricsWindow) -> sqlx::Result<BillingCounts> {
	sqlx::query_as(BILLING_COUNTS_SQL)
		.bind(w.previous_from)
		.bind(w.from)
		.bind(w.to)
		.fetch_one(db)
		.await
}
