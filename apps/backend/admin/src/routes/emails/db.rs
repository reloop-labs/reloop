//! Every SQL query the emails routes run.

use chrono::{DateTime, NaiveDateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{PgExecutor, PgPool, Postgres, QueryBuilder, types::Json};

use super::models::{
	ByOrganizationParams, ByOrganizationSort, ByOrganizationTotals, DomainSent, EmailEventRow,
	EmailListFilter, SortOrder,
};

/// `email_status` values; anything else matches no row.
pub const EMAIL_STATUSES: [&str; 7] = [
	"pending",
	"sent",
	"delivered",
	"failed",
	"bounced",
	"spam",
	"archived",
];

/// A row of `GET /v1/emails`.
#[derive(Debug, sqlx::FromRow)]
pub struct EmailListRow {
	pub id: String,
	pub organization_id: String,
	pub organization_name: Option<String>,
	pub from_email: String,
	pub to_emails: Value,
	pub subject: String,
	pub status: String,
	pub attachments: Option<Value>,
	pub created_at: NaiveDateTime,
	pub sent_at: Option<NaiveDateTime>,
}

/// `WHERE ..` for the list and its count. `status` must be a known
/// `email_status` (checked by the caller) so the index on it is usable.
fn push_filters(builder: &mut QueryBuilder<'_, Postgres>, filter: &EmailListFilter) {
	builder.push(" WHERE TRUE");
	if let Some(organization_id) = &filter.organization_id {
		builder
			.push(" AND organization_id = ")
			.push_bind(organization_id.clone());
	}
	if !filter.exclude_organization_ids.is_empty() {
		builder
			.push(" AND organization_id <> ALL(")
			.push_bind(filter.exclude_organization_ids.clone())
			.push(")");
	}
	if let Some(user_id) = &filter.user_id {
		builder.push(" AND user_id = ").push_bind(user_id.clone());
	}
	if let Some(status) = &filter.status {
		builder
			.push(" AND status = ")
			.push_bind(status.clone())
			.push("::email_status");
	}
	if let Some(since) = filter.since {
		builder.push(" AND created_at >= ").push_bind(since);
	}
	if let Some(until) = filter.until {
		builder.push(" AND created_at < ").push_bind(until);
	}
	if let Some(pattern) = &filter.pattern {
		builder
			.push(" AND (from_email ILIKE ")
			.push_bind(pattern.clone())
			.push(r" ESCAPE '\' OR subject ILIKE ")
			.push_bind(pattern.clone())
			.push(r" ESCAPE '\' OR to_emails::text ILIKE ")
			.push_bind(pattern.clone())
			.push(r" ESCAPE '\')");
	}
}

pub async fn count_emails(db: &PgPool, filter: &EmailListFilter) -> sqlx::Result<i64> {
	let mut builder = QueryBuilder::new("SELECT count(*) FROM email_log");
	push_filters(&mut builder, filter);
	builder.build_query_scalar().fetch_one(db).await
}

/// Newest first; `id` breaks ties so a page never repeats or skips a row
/// (a batch send writes many rows in the same millisecond). The
/// organization's name is a primary-key lookup per returned row (a
/// subquery, so the unqualified filter columns stay unambiguous).
fn list_query(filter: &EmailListFilter, limit: i64, offset: i64) -> QueryBuilder<'_, Postgres> {
	let mut builder = QueryBuilder::new(
		"SELECT id, organization_id, \
		 (SELECT o.name FROM organization o WHERE o.id = email_log.organization_id) AS organization_name, \
		 from_email, to_emails, subject, status::text AS status, \
		 attachments, created_at, sent_at FROM email_log",
	);
	push_filters(&mut builder, filter);
	builder
		.push(" ORDER BY created_at DESC, id DESC LIMIT ")
		.push_bind(limit)
		.push(" OFFSET ")
		.push_bind(offset);
	builder
}

pub async fn list_emails(
	db: &PgPool,
	filter: &EmailListFilter,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<EmailListRow>> {
	list_query(filter, limit, offset)
		.build_query_as()
		.fetch_all(db)
		.await
}

/// An organization with its own tab on the console's Emails page.
#[derive(Debug, sqlx::FromRow)]
pub struct EmailTabRow {
	pub organization_id: String,
	pub organization_name: String,
	pub created_at: NaiveDateTime,
}

/// The tabs, oldest first (the order admins added them).
pub async fn list_email_tabs(db: impl PgExecutor<'_>) -> sqlx::Result<Vec<EmailTabRow>> {
	sqlx::query_as(
		r#"SELECT t.organization_id, o.name AS organization_name, t.created_at
		FROM admin_email_tab t
		JOIN organization o ON o.id = t.organization_id
		ORDER BY t.created_at, t.organization_id"#,
	)
	.fetch_all(db)
	.await
}

pub async fn count_email_tabs(db: impl PgExecutor<'_>) -> sqlx::Result<i64> {
	sqlx::query_scalar("SELECT count(*) FROM admin_email_tab")
		.fetch_one(db)
		.await
}

pub async fn organization_exists(
	db: impl PgExecutor<'_>,
	organization_id: &str,
) -> sqlx::Result<bool> {
	sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM organization WHERE id = $1)")
		.bind(organization_id)
		.fetch_one(db)
		.await
}

/// `true` when the tab is new (an existing one is left as it is).
pub async fn insert_email_tab(
	db: impl PgExecutor<'_>,
	organization_id: &str,
	created_by: &str,
) -> sqlx::Result<bool> {
	let result = sqlx::query(
		"INSERT INTO admin_email_tab (organization_id, created_by) VALUES ($1, $2) \
		 ON CONFLICT (organization_id) DO NOTHING",
	)
	.bind(organization_id)
	.bind(created_by)
	.execute(db)
	.await?;
	Ok(result.rows_affected() == 1)
}

/// `true` when there was a tab to remove.
pub async fn delete_email_tab(
	db: impl PgExecutor<'_>,
	organization_id: &str,
) -> sqlx::Result<bool> {
	let result = sqlx::query("DELETE FROM admin_email_tab WHERE organization_id = $1")
		.bind(organization_id)
		.execute(db)
		.await?;
	Ok(result.rows_affected() == 1)
}

/// An `email_log` row with its organization and domain names.
#[derive(Debug, sqlx::FromRow)]
pub struct EmailDetailRow {
	pub id: String,
	pub message_id: String,
	pub organization_id: String,
	pub organization_name: Option<String>,
	pub domain_id: String,
	pub domain_name: Option<String>,
	pub user_id: Option<String>,
	pub apikey_id: Option<String>,
	pub from_email: String,
	pub from_name: Option<String>,
	pub to_emails: Value,
	pub cc_emails: Option<Value>,
	pub bcc_emails: Option<Value>,
	pub reply_to: Option<String>,
	pub subject: String,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
	pub raw_message: Option<String>,
	pub status: String,
	pub priority: String,
	pub error_message: Option<String>,
	pub provider: String,
	pub provider_message_id: Option<String>,
	pub size: i64,
	pub headers: Option<Value>,
	pub sent_at: Option<NaiveDateTime>,
	pub delivered_at: Option<NaiveDateTime>,
	pub failed_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
	pub attachments: Option<Value>,
}

pub async fn find_email(db: &PgPool, email_id: &str) -> sqlx::Result<Option<EmailDetailRow>> {
	sqlx::query_as(
		r#"SELECT e.id, e.message_id, e.organization_id, o.name AS organization_name,
			e.domain_id, d.domain AS domain_name, e.user_id, e.apikey_id,
			e.from_email, e.from_name, e.to_emails, e.cc_emails, e.bcc_emails, e.reply_to,
			e.subject, e.text_body, e.html_body, e.raw_message,
			e.status::text AS status, e.priority::text AS priority, e.error_message,
			e.provider, e.provider_message_id, e.size, e.headers,
			e.sent_at, e.delivered_at, e.failed_at, e.created_at, e.updated_at, e.attachments
		FROM email_log e
		LEFT JOIN organization o ON o.id = e.organization_id
		LEFT JOIN domain d ON d.id = e.domain_id
		WHERE e.id = $1"#,
	)
	.bind(email_id)
	.fetch_optional(db)
	.await
}

pub async fn list_events(db: &PgPool, email_id: &str) -> sqlx::Result<Vec<EmailEventRow>> {
	sqlx::query_as(
		r#"SELECT id, type::text AS type, metadata, created_at
		FROM email_event WHERE email_log_id = $1 ORDER BY created_at ASC"#,
	)
	.bind(email_id)
	.fetch_all(db)
	.await
}

/// What the attachment download reads.
#[derive(Debug, sqlx::FromRow)]
pub struct EmailRawRow {
	pub id: String,
	pub organization_id: String,
	pub raw_message: Option<String>,
	pub attachments: Option<Value>,
}

pub async fn find_email_raw(db: &PgPool, email_id: &str) -> sqlx::Result<Option<EmailRawRow>> {
	sqlx::query_as(
		"SELECT id, organization_id, raw_message, attachments FROM email_log WHERE id = $1",
	)
	.bind(email_id)
	.fetch_optional(db)
	.await
}

/// One organization of the rollup page, as `to_jsonb` writes it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct OrganizationRollupRow {
	pub organization_id: String,
	pub name: String,
	pub slug: String,
	pub plan: String,
	pub status: String,
	pub restricted: bool,
	pub is_suspect: bool,
	pub sent: i64,
	pub delivered: i64,
	pub pending: i64,
	pub bounced: i64,
	pub failed: i64,
	pub complained: i64,
	pub last_sent_at: NaiveDateTime,
	/// Up to three sending domains, most email first, then by name.
	pub top_domains: Vec<DomainSent>,
}

/// The rollup's page, its match count and the unfiltered totals.
#[derive(Debug, sqlx::FromRow)]
pub struct OrganizationRollup {
	#[sqlx(flatten)]
	pub totals: ByOrganizationTotals,
	pub total: i64,
	/// The largest `sent` among the organizations matching `q`.
	pub max_sent: i64,
	pub items: Json<Vec<OrganizationRollupRow>>,
}

/// The `ORDER BY` key of a sort; a fixed fragment, never user text.
fn sort_key(sort: ByOrganizationSort) -> &'static str {
	match sort {
		ByOrganizationSort::Sent => "m.sent",
		ByOrganizationSort::Delivered => "m.delivered",
		ByOrganizationSort::Bounced => "m.bounced",
		ByOrganizationSort::Failed => "m.failed",
		// Every grouped organization has `sent >= 1`.
		ByOrganizationSort::BounceRate => "(m.bounced::float8 / m.sent)",
		ByOrganizationSort::LastSentAt => "m.last_sent_at",
	}
}

/// `$1` since, `$2` until, `$3` the `ILIKE` pattern or null, `$4` limit,
/// `$5` offset.
///
/// One range scan of `email_log` through `email_log_idx_created_at`,
/// grouped by organization and sending domain (`per_dom`, materialized as
/// it is read twice); organizations sum their domains. The totals read
/// every group, the page and its count only the groups whose organization
/// matches `q`, and each page row picks its top domains from `per_dom`, so
/// `email_log` is never scanned a second time. The page comes back as one
/// JSON array so an offset past the end still returns the totals. Ties
/// break on the organization id so pages never overlap.
///
/// `archived` rows count in `sent` only (no email is archived today).
fn rollup_sql(sort: ByOrganizationSort, order: SortOrder) -> String {
	let key = sort_key(sort);
	let dir = match order {
		SortOrder::Desc => "DESC",
		SortOrder::Asc => "ASC",
	};
	format!(
		r#"WITH per_dom AS MATERIALIZED (
	SELECT organization_id, domain_id,
		count(*) AS sent,
		count(*) FILTER (WHERE status = 'delivered') AS delivered,
		count(*) FILTER (WHERE status IN ('pending', 'sent')) AS pending,
		count(*) FILTER (WHERE status = 'bounced') AS bounced,
		count(*) FILTER (WHERE status = 'failed') AS failed,
		count(*) FILTER (WHERE status = 'spam') AS complained,
		max(created_at) AS last_sent_at
	FROM email_log
	WHERE created_at >= $1 AND created_at < $2
	GROUP BY organization_id, domain_id
), per_org AS (
	SELECT organization_id,
		sum(sent)::bigint AS sent,
		sum(delivered)::bigint AS delivered,
		sum(pending)::bigint AS pending,
		sum(bounced)::bigint AS bounced,
		sum(failed)::bigint AS failed,
		sum(complained)::bigint AS complained,
		max(last_sent_at) AS last_sent_at
	FROM per_dom
	GROUP BY organization_id
), matched AS (
	SELECT p.*, o.name, o.slug, coalesce(pl.plan_id::text, 'free') AS plan,
		o.status::text AS status, o.restricted_at IS NOT NULL AS restricted, o.is_suspect
	FROM per_org p
	JOIN organization o ON o.id = p.organization_id
	LEFT JOIN organization_plan pl ON pl.organization_id = o.id
	WHERE $3::text IS NULL
		OR o.name ILIKE $3 ESCAPE '\' OR o.id ILIKE $3 ESCAPE '\' OR o.slug ILIKE $3 ESCAPE '\'
), page AS (
	SELECT m.*, row_number() OVER (ORDER BY {key} {dir}, m.organization_id) AS rn
	FROM matched m
	ORDER BY {key} {dir}, m.organization_id
	LIMIT $4 OFFSET $5
)
SELECT t.sent, t.delivered, t.pending, t.bounced, t.failed, t.complained, t.organizations,
	(SELECT count(*) FROM matched) AS total,
	(SELECT coalesce(max(sent), 0)::bigint FROM matched) AS max_sent,
	(SELECT coalesce(jsonb_agg(
		(to_jsonb(pg) - 'rn') || jsonb_build_object('top_domains', (
			SELECT coalesce(jsonb_agg(jsonb_build_object('domain', td.domain, 'sent', td.sent)
				ORDER BY td.sent DESC, td.domain), '[]'::jsonb)
			FROM (
				SELECT coalesce(d.domain, pd.domain_id) AS domain, pd.sent
				FROM per_dom pd
				LEFT JOIN domain d ON d.id = pd.domain_id
				WHERE pd.organization_id = pg.organization_id
				ORDER BY pd.sent DESC, coalesce(d.domain, pd.domain_id)
				LIMIT 3
			) td
		))
		ORDER BY pg.rn), '[]'::jsonb) FROM page pg) AS items
FROM (
	SELECT coalesce(sum(sent), 0)::bigint AS sent,
		coalesce(sum(delivered), 0)::bigint AS delivered,
		coalesce(sum(pending), 0)::bigint AS pending,
		coalesce(sum(bounced), 0)::bigint AS bounced,
		coalesce(sum(failed), 0)::bigint AS failed,
		coalesce(sum(complained), 0)::bigint AS complained,
		count(*) AS organizations
	FROM per_org
) t"#
	)
}

pub async fn organization_rollup(
	db: &PgPool,
	params: &ByOrganizationParams,
) -> sqlx::Result<OrganizationRollup> {
	sqlx::query_as(&rollup_sql(params.sort, params.order))
		.bind(params.since)
		.bind(params.until)
		.bind(params.pattern.as_deref())
		.bind(params.limit)
		.bind(params.offset)
		.fetch_one(db)
		.await
}

/// Abuse events still `open` raised in `[since, until)`, per organization
/// in `organization_ids` (through `abuse_event_idx_org_created`).
pub async fn open_abuse_counts(
	db: &PgPool,
	organization_ids: &[String],
	since: DateTime<Utc>,
	until: DateTime<Utc>,
) -> sqlx::Result<Vec<(String, i64)>> {
	sqlx::query_as(
		r#"SELECT organization_id, count(*) FROM abuse_event
		WHERE organization_id = ANY($1) AND created_at >= $2 AND created_at < $3
			AND status = 'open'
		GROUP BY organization_id"#,
	)
	.bind(organization_ids)
	.bind(since)
	.bind(until)
	.fetch_all(db)
	.await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn rollup_sorts_by_a_fixed_key_then_id() {
		let sql = rollup_sql(ByOrganizationSort::BounceRate, SortOrder::Asc);
		assert!(
			sql.contains("ORDER BY (m.bounced::float8 / m.sent) ASC, m.organization_id"),
			"{sql}"
		);
		assert!(sql.contains(r"o.slug ILIKE $3 ESCAPE '\'"), "{sql}");
		let sql = rollup_sql(ByOrganizationSort::Sent, SortOrder::Desc);
		assert!(
			sql.contains("ORDER BY m.sent DESC, m.organization_id"),
			"{sql}"
		);
	}

	#[test]
	fn list_filters_on_the_window() {
		let filter = EmailListFilter {
			since: Some(NaiveDateTime::default()),
			until: Some(NaiveDateTime::default()),
			..Default::default()
		};
		let sql = list_query(&filter, 50, 0).into_sql();
		assert!(
			sql.contains("AND created_at >= $1 AND created_at < $2"),
			"{sql}"
		);
	}

	#[test]
	fn list_excludes_organizations() {
		let filter = EmailListFilter {
			exclude_organization_ids: vec!["org_a".into(), "org_b".into()],
			..Default::default()
		};
		let sql = list_query(&filter, 50, 0).into_sql();
		assert!(sql.contains("AND organization_id <> ALL($1)"), "{sql}");
		let sql = list_query(&EmailListFilter::default(), 50, 0).into_sql();
		assert!(!sql.contains("<> ALL"), "{sql}");
	}

	#[test]
	fn list_breaks_created_at_ties_by_id() {
		let sql = list_query(&EmailListFilter::default(), 50, 0).into_sql();
		assert!(
			sql.contains("ORDER BY created_at DESC, id DESC LIMIT"),
			"{sql}"
		);
	}
}
