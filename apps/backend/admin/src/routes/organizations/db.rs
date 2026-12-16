//! Every SQL query the organizations routes run. `LIKE` input is escaped
//! (`crate::extract::contains_pattern`), enum columns are read as text and
//! written with an explicit cast.

use std::collections::HashMap;

use chrono::NaiveDateTime;
use reloop_service::{
	billing,
	org_plan::plan_inbox_cap,
	pricing::{PlanId, PlanLimits},
};
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, QueryBuilder};

use super::models::*;
use crate::models::SuspectColumns;

// ── List ───────────────────────────────────────────────────────────────────

/// The list filters, already validated.
#[derive(Debug, Default)]
pub struct OrganizationFilters {
	/// `%term%`, escaped.
	pub pattern: Option<String>,
	pub status: Option<OrganizationStatus>,
	pub plan: Option<PlanFilter>,
	pub is_suspect: Option<bool>,
}

const LIST_FROM: &str = " FROM organization o
	LEFT JOIN organization_credits c ON c.organization_id = o.id
	LEFT JOIN organization_plan p ON p.organization_id = o.id";

fn push_filters(qb: &mut QueryBuilder<'_, Postgres>, filters: &OrganizationFilters) {
	qb.push(" WHERE TRUE");
	if let Some(is_suspect) = filters.is_suspect {
		qb.push(" AND o.is_suspect = ").push_bind(is_suspect);
	}
	if let Some(status) = filters.status {
		qb.push(" AND o.status::text = ").push_bind(status.as_str());
	}
	if let Some(pattern) = &filters.pattern {
		qb.push(" AND (o.name ILIKE ")
			.push_bind(pattern.clone())
			.push(" ESCAPE '\\' OR o.slug ILIKE ")
			.push_bind(pattern.clone())
			.push(" ESCAPE '\\')");
	}
	match filters.plan {
		Some(PlanFilter::Free) => {
			qb.push(" AND (p.plan_id = 'free' OR p.plan_id IS NULL)");
		}
		Some(plan) => {
			qb.push(" AND p.plan_id::text = ").push_bind(plan.as_str());
		}
		None => {}
	}
}

pub async fn count_organizations(db: &PgPool, filters: &OrganizationFilters) -> sqlx::Result<i64> {
	let mut qb = QueryBuilder::new("SELECT count(*)");
	qb.push(LIST_FROM);
	push_filters(&mut qb, filters);
	qb.build_query_scalar().fetch_one(db).await
}

pub async fn list_organizations(
	db: &PgPool,
	filters: &OrganizationFilters,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<OrganizationListRow>> {
	let mut qb = QueryBuilder::new(
		"SELECT o.id, o.name, o.slug, o.status::text AS status, o.created_at, o.billing_email,
			c.credits_remaining, c.prepaid_credits, c.prepaid_expires_at,
			p.plan_id::text AS plan_id, o.is_suspect, o.suspect_reason, o.suspect_severity,
			o.suspect_category, o.suspect_updated_at",
	);
	qb.push(LIST_FROM);
	push_filters(&mut qb, filters);
	qb.push(" ORDER BY o.created_at DESC, o.id DESC LIMIT ")
		.push_bind(limit)
		.push(" OFFSET ")
		.push_bind(offset);
	qb.build_query_as().fetch_all(db).await
}

/// Members per organization.
pub async fn member_counts(db: &PgPool, org_ids: &[String]) -> sqlx::Result<HashMap<String, i64>> {
	if org_ids.is_empty() {
		return Ok(HashMap::new());
	}
	let rows: Vec<(String, i64)> = sqlx::query_as(
		"SELECT organization_id, count(*) FROM member WHERE organization_id = ANY($1) GROUP BY organization_id",
	)
	.bind(org_ids)
	.fetch_all(db)
	.await?;
	Ok(rows.into_iter().collect())
}

/// Live (not deleted) domains per organization.
pub async fn domain_counts(db: &PgPool, org_ids: &[String]) -> sqlx::Result<HashMap<String, i64>> {
	if org_ids.is_empty() {
		return Ok(HashMap::new());
	}
	let rows: Vec<(String, i64)> = sqlx::query_as(
		"SELECT organization_id, count(*) FROM domain
		WHERE deleted_at IS NULL AND organization_id = ANY($1) GROUP BY organization_id",
	)
	.bind(org_ids)
	.fetch_all(db)
	.await?;
	Ok(rows.into_iter().collect())
}

// ── Detail ─────────────────────────────────────────────────────────────────

const ORGANIZATION_COLUMNS: &str = "id, name, slug, status::text AS status, created_at, updated_at,
	billing_email, billing_name, logo, external_customer_id, is_suspect, suspect_reason,
	suspect_severity, suspect_category, suspect_updated_at";

pub async fn find_organization<'e>(
	executor: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Option<OrganizationRow>> {
	sqlx::query_as(&format!(
		"SELECT {ORGANIZATION_COLUMNS} FROM organization WHERE id = $1"
	))
	.bind(organization_id)
	.fetch_optional(executor)
	.await
}

/// The organization row, locked until the transaction ends.
pub async fn lock_organization(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<OrganizationRow>> {
	sqlx::query_as(&format!(
		"SELECT {ORGANIZATION_COLUMNS} FROM organization WHERE id = $1 FOR UPDATE"
	))
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

/// The active reputation pause that expires last, if any.
pub async fn active_sending_block(
	db: &PgPool,
	organization_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<Option<SendingBlockRow>> {
	sqlx::query_as(
		r#"SELECT d.domain, b.reason::text AS reason, b.bounce_rate::text AS bounce_rate,
			b.complaint_rate::text AS complaint_rate, b.expires_at, b.created_at
		FROM org_sending_block b
		LEFT JOIN domain d ON d.id = b.domain_id
		WHERE b.organization_id = $1 AND b.released_at IS NULL AND b.expires_at > $2
		ORDER BY b.expires_at DESC
		LIMIT 1"#,
	)
	.bind(organization_id)
	.bind(now)
	.fetch_optional(db)
	.await
}

pub async fn members(db: &PgPool, organization_id: &str) -> sqlx::Result<Vec<OrganizationMember>> {
	sqlx::query_as(
		r#"SELECT m.id, m.role, m.user_id, u.name AS user_name, u.email AS user_email,
			u.image AS user_image, COALESCE(u.banned, false) AS user_banned,
			u.role::text AS user_role, m.created_at
		FROM member m
		JOIN "user" u ON u.id = m.user_id
		WHERE m.organization_id = $1
		ORDER BY m.created_at DESC"#,
	)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

pub async fn domains(db: &PgPool, organization_id: &str) -> sqlx::Result<Vec<DomainRow>> {
	sqlx::query_as(
		r#"SELECT id, domain, status::text AS status, system_verified, created_at, registered_at,
			daily_cap_override, sending_blocked_at, sending_blocked_message, sending_blocked_source
		FROM domain
		WHERE organization_id = $1 AND deleted_at IS NULL
		ORDER BY created_at DESC"#,
	)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

const CREDITS_COLUMNS: &str =
	"id, credits_used, credits_remaining, monthly_credits, prepaid_credits,
	prepaid_expires_at, status, current_period_start, current_period_end";

pub async fn credits<'e>(
	executor: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Option<CreditsRow>> {
	sqlx::query_as(&format!(
		"SELECT {CREDITS_COLUMNS} FROM organization_credits WHERE organization_id = $1 LIMIT 1"
	))
	.bind(organization_id)
	.fetch_optional(executor)
	.await
}

const PLAN_COLUMNS: &str = "id, plan_id::text AS plan_id, monthly_emails, daily_email_limit,
	overage_enabled, max_agent_inboxes, max_webhooks, max_custom_domains, max_attachment_bytes,
	data_retention_days, dedicated_ip_count, max_smtp_providers";

pub async fn plan<'e>(
	executor: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Option<PlanRow>> {
	sqlx::query_as(&format!(
		"SELECT {PLAN_COLUMNS} FROM organization_plan WHERE organization_id = $1 LIMIT 1"
	))
	.bind(organization_id)
	.fetch_optional(executor)
	.await
}

pub async fn api_keys(db: &PgPool, organization_id: &str) -> sqlx::Result<Vec<OrganizationApiKey>> {
	sqlx::query_as(
		r#"SELECT k.id, k.name, k.prefix, k.start, k.enabled, k.user_id, u.email AS user_email,
			k.request_count, k.last_request, k.expires_at, k.created_at
		FROM apikey k
		JOIN "user" u ON u.id = k.user_id
		WHERE k.organization_id = $1
		ORDER BY k.created_at DESC
		LIMIT 100"#,
	)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

pub async fn templates(
	db: &PgPool,
	organization_id: &str,
) -> sqlx::Result<Vec<OrganizationTemplate>> {
	sqlx::query_as(
		r#"SELECT id, name, status::text AS status, subject, from_email,
			COALESCE(current_version, 1) AS current_version, updated_at, created_at
		FROM template
		WHERE organization_id = $1 AND deleted_at IS NULL
		ORDER BY updated_at DESC
		LIMIT 100"#,
	)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

pub async fn webhooks(
	db: &PgPool,
	organization_id: &str,
) -> sqlx::Result<Vec<OrganizationWebhook>> {
	sqlx::query_as(
		r#"SELECT id, name, url, status::text AS status, created_at, updated_at
		FROM webhook
		WHERE organization_id = $1
		ORDER BY created_at DESC
		LIMIT 100"#,
	)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

pub async fn mailboxes(
	db: &PgPool,
	organization_id: &str,
) -> sqlx::Result<Vec<OrganizationMailbox>> {
	sqlx::query_as(
		r#"SELECT m.id, m.email, m.display_name, m.status::text AS status, d.domain, m.created_at
		FROM mailbox m
		LEFT JOIN domain d ON d.id = m.domain_id
		WHERE m.organization_id = $1
		ORDER BY m.created_at DESC
		LIMIT 10"#,
	)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

pub async fn recent_emails(
	db: &PgPool,
	organization_id: &str,
) -> sqlx::Result<Vec<RecentEmailRow>> {
	sqlx::query_as(
		r#"SELECT id, from_email, to_emails, subject, status::text AS status, attachments,
			created_at, sent_at
		FROM email_log
		WHERE organization_id = $1
		ORDER BY created_at DESC
		LIMIT 40"#,
	)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

pub async fn support_conversations(
	db: &PgPool,
	organization_id: &str,
) -> sqlx::Result<Vec<OrganizationSupportConversation>> {
	sqlx::query_as(
		r#"SELECT c.id, c.user_id, c.status::text AS status, c.last_message_at,
			c.last_message_preview, c.created_at, u.name AS user_name, u.email AS user_email
		FROM support_conversation c
		LEFT JOIN "user" u ON u.id = c.user_id
		WHERE c.organization_id = $1
		ORDER BY c.last_message_at DESC
		LIMIT 30"#,
	)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

pub async fn recent_audit(
	db: &PgPool,
	organization_id: &str,
) -> sqlx::Result<Vec<OrganizationAuditItem>> {
	sqlx::query_as(
		r#"SELECT a.id, COALESCE(a.actor_user_id, 'system') AS actor_user_id, u.email AS actor_email, u.name AS actor_name, a.action,
			a.resource_type, a.resource_id, a.metadata, a.created_at
		FROM admin_audit_log a
		LEFT JOIN "user" u ON u.id = a.actor_user_id
		WHERE a.organization_id = $1
		ORDER BY a.created_at DESC
		LIMIT 40"#,
	)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// API keys, live templates, webhooks, mailboxes and emails, in one round
/// trip.
pub async fn resource_counts(db: &PgPool, organization_id: &str) -> sqlx::Result<ResourceCounts> {
	sqlx::query_as(
		r#"SELECT
			(SELECT count(*) FROM apikey WHERE organization_id = $1) AS api_keys,
			(SELECT count(*) FROM template WHERE organization_id = $1 AND deleted_at IS NULL) AS templates,
			(SELECT count(*) FROM webhook WHERE organization_id = $1) AS webhooks,
			(SELECT count(*) FROM mailbox WHERE organization_id = $1) AS mailboxes,
			(SELECT count(*) FROM email_log WHERE organization_id = $1) AS emails"#,
	)
	.bind(organization_id)
	.fetch_one(db)
	.await
}

/// Sent / failed / bounced / delivered since `today` and since `week`, in
/// one scan (TS ran eight counts). `week` must not be after `today`.
pub async fn email_stats(
	db: &PgPool,
	organization_id: &str,
	today: NaiveDateTime,
	week: NaiveDateTime,
) -> sqlx::Result<EmailStatsRow> {
	sqlx::query_as(
		r#"SELECT
			count(*) FILTER (WHERE status = 'sent' AND created_at >= $2) AS sent_today,
			count(*) FILTER (WHERE status = 'failed' AND created_at >= $2) AS failed_today,
			count(*) FILTER (WHERE status = 'bounced' AND created_at >= $2) AS bounced_today,
			count(*) FILTER (WHERE status = 'delivered' AND created_at >= $2) AS delivered_today,
			count(*) FILTER (WHERE status = 'sent') AS sent_week,
			count(*) FILTER (WHERE status = 'failed') AS failed_week,
			count(*) FILTER (WHERE status = 'bounced') AS bounced_week,
			count(*) FILTER (WHERE status = 'delivered') AS delivered_week
		FROM email_log
		WHERE organization_id = $1 AND created_at >= $3
			AND status IN ('sent', 'failed', 'bounced', 'delivered')"#,
	)
	.bind(organization_id)
	.bind(today)
	.bind(week)
	.fetch_one(db)
	.await
}

/// Emails per domain since `since` (the UTC day start).
pub async fn sent_by_domain(
	db: &PgPool,
	domain_ids: &[String],
	since: NaiveDateTime,
) -> sqlx::Result<HashMap<String, i64>> {
	if domain_ids.is_empty() {
		return Ok(HashMap::new());
	}
	let rows: Vec<(String, i64)> = sqlx::query_as(
		"SELECT domain_id, count(*) FROM email_log
		WHERE domain_id = ANY($1) AND created_at >= $2 GROUP BY domain_id",
	)
	.bind(domain_ids)
	.bind(since)
	.fetch_all(db)
	.await?;
	Ok(rows.into_iter().collect())
}

// ── Status / suspect ───────────────────────────────────────────────────────

/// Sets the status. Reactivating also ends an abuse restriction, which the
/// caller does through `abuse::service::end_restriction`.
pub async fn set_status(
	conn: &mut PgConnection,
	organization_id: &str,
	status: OrganizationStatus,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE organization SET status = $2::organization_status, updated_at = $3 WHERE id = $1",
	)
	.bind(organization_id)
	.bind(status.as_str())
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

pub async fn set_organization_suspect(
	conn: &mut PgConnection,
	organization_id: &str,
	fields: &SuspectColumns<'_>,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE organization SET is_suspect = $2, suspect_reason = $3, suspect_severity = $4,
			suspect_category = $5, suspect_updated_at = $6, updated_at = $6
		WHERE id = $1",
	)
	.bind(organization_id)
	.bind(fields.is_suspect)
	.bind(fields.reason)
	.bind(fields.severity)
	.bind(fields.category)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// Flags (or clears) every member of the organization; returns how many.
pub async fn set_members_suspect(
	conn: &mut PgConnection,
	organization_id: &str,
	fields: &SuspectColumns<'_>,
	now: NaiveDateTime,
) -> sqlx::Result<u64> {
	let done = sqlx::query(
		r#"UPDATE "user" SET is_suspect = $2, suspect_reason = $3, suspect_severity = $4,
			suspect_category = $5, suspect_updated_at = $6, updated_at = $6
		WHERE id IN (SELECT user_id FROM member WHERE organization_id = $1)"#,
	)
	.bind(organization_id)
	.bind(fields.is_suspect)
	.bind(fields.reason)
	.bind(fields.severity)
	.bind(fields.category)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(done.rows_affected())
}

// ── Plan changes ───────────────────────────────────────────────────────────

pub async fn lock_plan(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<PlanRow>> {
	sqlx::query_as(&format!(
		"SELECT {PLAN_COLUMNS} FROM organization_plan WHERE organization_id = $1 LIMIT 1 FOR UPDATE"
	))
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

/// Any credits row of the organization (convert-plan), locked.
pub async fn lock_credits(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<CreditsRow>> {
	sqlx::query_as(&format!(
		"SELECT {CREDITS_COLUMNS} FROM organization_credits WHERE organization_id = $1 LIMIT 1 FOR UPDATE"
	))
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

/// The organization's `active` credits row (downgrade), locked.
pub async fn lock_active_credits(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<CreditsRow>> {
	sqlx::query_as(&format!(
		"SELECT {CREDITS_COLUMNS} FROM organization_credits
		WHERE organization_id = $1 AND status = 'active' LIMIT 1 FOR UPDATE"
	))
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

pub async fn lock_subscription(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<SubscriptionRow>> {
	sqlx::query_as(
		"SELECT id, status::text AS status, polar_subscription_id FROM organization_subscription
		WHERE organization_id = $1 LIMIT 1 FOR UPDATE",
	)
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

/// Writes `limits` over the plan row `plan_row_id`.
pub async fn update_plan(
	conn: &mut PgConnection,
	plan_row_id: &str,
	limits: &PlanLimits,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE organization_plan SET plan_id = $2::plan_id, monthly_emails = $3,
			daily_email_limit = $4, overage_enabled = $5, max_agent_inboxes = $6, max_webhooks = $7,
			max_custom_domains = $8, max_attachment_bytes = $9, data_retention_days = $10,
			dedicated_ip_count = $11, max_smtp_providers = $12, updated_at = $13
		WHERE id = $1",
	)
	.bind(plan_row_id)
	.bind(limits.plan_id.as_str())
	.bind(limits.monthly_emails)
	.bind(limits.daily_email_limit)
	.bind(limits.overage_enabled)
	.bind(limits.max_agent_inboxes)
	.bind(limits.max_webhooks)
	.bind(limits.max_custom_domains)
	.bind(limits.max_attachment_bytes)
	.bind(limits.data_retention_days)
	.bind(limits.dedicated_ip_count)
	.bind(limits.max_smtp_providers)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

pub async fn insert_plan(
	conn: &mut PgConnection,
	organization_id: &str,
	limits: &PlanLimits,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"INSERT INTO organization_plan (id, organization_id, plan_id, monthly_emails,
			daily_email_limit, overage_enabled, max_agent_inboxes, max_webhooks, max_custom_domains,
			max_attachment_bytes, data_retention_days, dedicated_ip_count, max_smtp_providers,
			created_at, updated_at)
		VALUES ($1, $2, $3::plan_id, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $14)",
	)
	.bind(format!("opl_{}", cuid2::create_id()))
	.bind(organization_id)
	.bind(limits.plan_id.as_str())
	.bind(limits.monthly_emails)
	.bind(limits.daily_email_limit)
	.bind(limits.overage_enabled)
	.bind(limits.max_agent_inboxes)
	.bind(limits.max_webhooks)
	.bind(limits.max_custom_domains)
	.bind(limits.max_attachment_bytes)
	.bind(limits.data_retention_days)
	.bind(limits.dedicated_ip_count)
	.bind(limits.max_smtp_providers)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// `syncInboxesToPlanCap`: suspends active inboxes over the cap and
/// re-activates suspended ones back within it (oldest first; disabled
/// inboxes are untouched). Self-hosted re-activates everything.
pub async fn sync_inboxes_to_plan_cap(
	conn: &mut PgConnection,
	organization_id: &str,
	max_agent_inboxes: i64,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	if billing::is_self_hosted() {
		sqlx::query(
			"UPDATE mailbox SET status = 'active', updated_at = $2
			WHERE organization_id = $1 AND status = 'suspended'",
		)
		.bind(organization_id)
		.bind(now)
		.execute(conn)
		.await?;
		return Ok(());
	}

	// Same lock as inbox creation, so a concurrent create can't slip past.
	sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
		.bind(format!("{organization_id}:inbox"))
		.execute(&mut *conn)
		.await?;

	let rows: Vec<(String, String)> = sqlx::query_as(
		"SELECT id, status::text FROM mailbox WHERE organization_id = $1 ORDER BY created_at ASC, id ASC",
	)
	.bind(organization_id)
	.fetch_all(&mut *conn)
	.await?;
	let cap = i32::try_from(max_agent_inboxes).unwrap_or(i32::MAX);
	let (reactivate, suspend) = plan_inbox_cap(&rows, cap);

	for (ids, status) in [(reactivate, "active"), (suspend, "suspended")] {
		if ids.is_empty() {
			continue;
		}
		sqlx::query(
			"UPDATE mailbox SET status = $2::mailbox_status, updated_at = $3 WHERE id = ANY($1)",
		)
		.bind(&ids)
		.bind(status)
		.bind(now)
		.execute(&mut *conn)
		.await?;
	}
	Ok(())
}

/// A new active credits row for a fresh period; returns its id.
pub async fn insert_credits(
	conn: &mut PgConnection,
	organization_id: &str,
	monthly: i64,
	period_start: NaiveDateTime,
	period_end: NaiveDateTime,
) -> sqlx::Result<String> {
	let id = format!("ocr_{}", cuid2::create_id());
	sqlx::query(
		"INSERT INTO organization_credits (id, organization_id, credits_used, credits_remaining,
			monthly_credits, current_period_start, current_period_end, status)
		VALUES ($1, $2, 0, $3, $3, $4, $5, 'active')",
	)
	.bind(&id)
	.bind(organization_id)
	.bind(monthly)
	.bind(period_start)
	.bind(period_end)
	.execute(conn)
	.await?;
	Ok(id)
}

/// Sets the monthly allowance and the remaining balance.
pub async fn set_credit_allowance(
	conn: &mut PgConnection,
	credits_id: &str,
	monthly: i64,
	remaining: i64,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE organization_credits SET monthly_credits = $2, credits_remaining = $3, updated_at = $4
		WHERE id = $1",
	)
	.bind(credits_id)
	.bind(monthly)
	.bind(remaining)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// `refillCreditsFromPlan`'s update: a fresh period with the full allowance.
pub async fn refill_credits(
	conn: &mut PgConnection,
	credits_id: &str,
	monthly: i64,
	period_start: NaiveDateTime,
	period_end: NaiveDateTime,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE organization_credits SET credits_used = 0, credits_remaining = $2,
			monthly_credits = $2, current_period_start = $3, current_period_end = $4, updated_at = $5
		WHERE id = $1",
	)
	.bind(credits_id)
	.bind(monthly)
	.bind(period_start)
	.bind(period_end)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// One `credit_ledger` row.
pub struct LedgerEntry<'a> {
	pub organization_id: &'a str,
	pub credits_id: &'a str,
	/// A `ledger_entry_type` value.
	pub entry_type: &'static str,
	pub delta: i64,
	pub balance_after: i64,
	pub reason: String,
}

pub async fn insert_ledger(conn: &mut PgConnection, entry: &LedgerEntry<'_>) -> sqlx::Result<()> {
	sqlx::query(
		"INSERT INTO credit_ledger (id, organization_id, organization_credits_id, entry_type, delta,
			balance_after, reason)
		VALUES ($1, $2, $3, $4::ledger_entry_type, $5, $6, $7)",
	)
	.bind(format!("cld_{}", cuid2::create_id()))
	.bind(entry.organization_id)
	.bind(entry.credits_id)
	.bind(entry.entry_type)
	.bind(entry.delta)
	.bind(entry.balance_after)
	.bind(&entry.reason)
	.execute(conn)
	.await?;
	Ok(())
}

/// Convert-plan: the subscription moves to `plan`, active.
pub async fn activate_subscription(
	conn: &mut PgConnection,
	subscription_id: &str,
	plan: PlanId,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE organization_subscription SET plan_id = $2::plan_id, status = 'active', updated_at = $3
		WHERE id = $1",
	)
	.bind(subscription_id)
	.bind(plan.as_str())
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

pub async fn insert_subscription(
	conn: &mut PgConnection,
	organization_id: &str,
	plan: PlanId,
	period_start: NaiveDateTime,
	period_end: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"INSERT INTO organization_subscription (id, organization_id, plan_id, status, billing_cycle,
			current_period_start, current_period_end, created_at, updated_at)
		VALUES ($1, $2, $3::plan_id, 'active', 'monthly', $4, $5, $4, $4)",
	)
	.bind(format!("osb_{}", cuid2::create_id()))
	.bind(organization_id)
	.bind(plan.as_str())
	.bind(period_start)
	.bind(period_end)
	.execute(conn)
	.await?;
	Ok(())
}

/// Downgrade: the subscription restarts on `plan` for the new period.
pub async fn reset_subscription(
	conn: &mut PgConnection,
	subscription_id: &str,
	plan: PlanId,
	period_start: NaiveDateTime,
	period_end: NaiveDateTime,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE organization_subscription SET plan_id = $2::plan_id, status = 'active',
			current_period_start = $3, current_period_end = $4, cancel_at_period_end = false,
			past_due_since = NULL, updated_at = $5
		WHERE id = $1",
	)
	.bind(subscription_id)
	.bind(plan.as_str())
	.bind(period_start)
	.bind(period_end)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// `closeBillingPeriod`: records the period that just ended (once per
/// start).
pub struct ClosedPeriod<'a> {
	pub organization_id: &'a str,
	pub plan_id: &'a str,
	pub period_start: NaiveDateTime,
	pub period_end: NaiveDateTime,
	pub included_emails: i32,
	pub emails_used: i32,
}

pub async fn close_billing_period(
	conn: &mut PgConnection,
	period: &ClosedPeriod<'_>,
) -> sqlx::Result<()> {
	sqlx::query(
		"INSERT INTO billing_period (id, organization_id, plan_id, period_start, period_end,
			included_emails, emails_used, emails_overage, polar_order_id)
		VALUES ($1, $2, $3::plan_id, $4, $5, $6, $7, $8, NULL)
		ON CONFLICT DO NOTHING",
	)
	.bind(format!("bpe_{}", cuid2::create_id()))
	.bind(period.organization_id)
	.bind(period.plan_id)
	.bind(period.period_start)
	.bind(period.period_end)
	.bind(period.included_emails)
	.bind(period.emails_used)
	.bind(billing::close_period_snapshot(period.included_emails, period.emails_used).emails_overage)
	.execute(conn)
	.await?;
	Ok(())
}
