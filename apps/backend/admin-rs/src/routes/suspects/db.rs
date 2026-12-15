//! Every SQL query the suspects routes run.
//!
//! TS loaded every suspected user and organization (with their member
//! rows) and paged the merged list in memory. Here one `UNION ALL` is
//! ordered and paged in Postgres, by the same key: the latest suspect
//! update, else the creation time.
//!
//! Parameters shared by every query: `$1` status (`active` | `suspended` |
//! `all`), `$2` severity, `$3` category, `$4` escaped `ILIKE` pattern (each
//! NULL when absent), `$5` type (`all` | `user` | `organization`).

use sqlx::PgExecutor;

use super::models::{SuspectRow, SuspectStats};

/// The suspension / ban lifecycle filter.
const USER_STATUS: &str = r#"(
	$1 = 'all'
	OR ($1 = 'active' AND u.banned IS NOT TRUE)
	OR ($1 = 'suspended' AND u.banned IS TRUE)
)"#;

const ORG_STATUS: &str = r#"(
	$1 = 'all'
	OR ($1 = 'active' AND o.status <> 'suspended')
	OR ($1 = 'suspended' AND o.status = 'suspended')
)"#;

fn users_select() -> String {
	format!(
		r#"SELECT 'user' AS kind, u.id, u.name, u.email AS identifier, u.email,
			NULL::text AS slug, COALESCE(u.banned, false) AS is_suspended,
			u.is_suspect, u.suspect_reason, u.suspect_severity, u.suspect_category,
			u.suspect_updated_at, u.created_at,
			(SELECT count(*) FROM member m WHERE m.user_id = u.id) AS associated_count,
			true AS has_associated_name,
			(SELECT o.name FROM organization o WHERE o.id = u.active_organization_id) AS associated_name
		FROM "user" u
		WHERE u.is_suspect = true AND {USER_STATUS}
			AND ($2::text IS NULL OR u.suspect_severity = $2)
			AND ($3::text IS NULL OR u.suspect_category = $3)
			AND ($4::text IS NULL OR u.name ILIKE $4 ESCAPE '\'
				OR u.email ILIKE $4 ESCAPE '\' OR u.suspect_reason ILIKE $4 ESCAPE '\')
			AND $5 IN ('all', 'user')"#
	)
}

/// The contact email is the billing email, else a member's (owners and
/// admins first).
fn orgs_select() -> String {
	format!(
		r#"SELECT 'organization' AS kind, o.id, o.name,
			COALESCE(NULLIF(c.email, ''), o.slug) AS identifier, NULLIF(c.email, '') AS email,
			o.slug, o.status = 'suspended' AS is_suspended,
			o.is_suspect, o.suspect_reason, o.suspect_severity, o.suspect_category,
			o.suspect_updated_at, o.created_at,
			(SELECT count(*) FROM member m WHERE m.organization_id = o.id) AS associated_count,
			false AS has_associated_name,
			NULL::text AS associated_name
		FROM organization o
		LEFT JOIN LATERAL (
			SELECT COALESCE(NULLIF(o.billing_email, ''), (
				SELECT mu.email FROM member mm
				JOIN "user" mu ON mu.id = mm.user_id
				WHERE mm.organization_id = o.id AND mu.email <> ''
				ORDER BY (mm.role IN ('owner', 'admin')) DESC, mm.created_at DESC
				LIMIT 1
			)) AS email
		) c ON true
		WHERE o.is_suspect = true AND {ORG_STATUS}
			AND ($2::text IS NULL OR o.suspect_severity = $2)
			AND ($3::text IS NULL OR o.suspect_category = $3)
			AND ($4::text IS NULL OR o.name ILIKE $4 ESCAPE '\' OR o.slug ILIKE $4 ESCAPE '\'
				OR o.billing_email ILIKE $4 ESCAPE '\' OR o.suspect_reason ILIKE $4 ESCAPE '\')
			AND $5 IN ('all', 'organization')"#
	)
}

pub struct Filters<'a> {
	pub status: &'a str,
	pub severity: Option<&'a str>,
	pub category: Option<&'a str>,
	pub pattern: Option<&'a str>,
	pub kind: &'a str,
}

/// The merged, ordered page.
pub async fn page<'e>(
	executor: impl PgExecutor<'e>,
	filters: &Filters<'_>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<SuspectRow>> {
	sqlx::query_as(&format!(
		r#"SELECT * FROM ({} UNION ALL {}) s
		ORDER BY COALESCE(s.suspect_updated_at, s.created_at) DESC, s.kind, s.id
		LIMIT $6 OFFSET $7"#,
		users_select(),
		orgs_select()
	))
	.bind(filters.status)
	.bind(filters.severity)
	.bind(filters.category)
	.bind(filters.pattern)
	.bind(filters.kind)
	.bind(limit)
	.bind(offset)
	.fetch_all(executor)
	.await
}

/// How many rows the filtered list has.
pub async fn total<'e>(executor: impl PgExecutor<'e>, filters: &Filters<'_>) -> sqlx::Result<i64> {
	sqlx::query_scalar(&format!(
		r#"SELECT
			(SELECT count(*) FROM "user" u
				WHERE u.is_suspect = true AND {USER_STATUS}
					AND ($2::text IS NULL OR u.suspect_severity = $2)
					AND ($3::text IS NULL OR u.suspect_category = $3)
					AND ($4::text IS NULL OR u.name ILIKE $4 ESCAPE '\'
						OR u.email ILIKE $4 ESCAPE '\' OR u.suspect_reason ILIKE $4 ESCAPE '\')
					AND $5 IN ('all', 'user'))
			+ (SELECT count(*) FROM organization o
				WHERE o.is_suspect = true AND {ORG_STATUS}
					AND ($2::text IS NULL OR o.suspect_severity = $2)
					AND ($3::text IS NULL OR o.suspect_category = $3)
					AND ($4::text IS NULL OR o.name ILIKE $4 ESCAPE '\' OR o.slug ILIKE $4 ESCAPE '\'
						OR o.billing_email ILIKE $4 ESCAPE '\' OR o.suspect_reason ILIKE $4 ESCAPE '\')
					AND $5 IN ('all', 'organization'))"#
	))
	.bind(filters.status)
	.bind(filters.severity)
	.bind(filters.category)
	.bind(filters.pattern)
	.bind(filters.kind)
	.fetch_one(executor)
	.await
}

/// Overall stats under the lifecycle filter only (not type, severity,
/// category or search), as TS computed them.
pub async fn stats<'e>(executor: impl PgExecutor<'e>, status: &str) -> sqlx::Result<SuspectStats> {
	sqlx::query_as(&format!(
		r#"WITH us AS (
			SELECT count(*) AS total,
				count(*) FILTER (WHERE u.suspect_severity = 'critical') AS critical,
				count(*) FILTER (WHERE u.suspect_severity = 'high') AS high
			FROM "user" u WHERE u.is_suspect = true AND {USER_STATUS}
		), os AS (
			SELECT count(*) AS total,
				count(*) FILTER (WHERE o.suspect_severity = 'critical') AS critical,
				count(*) FILTER (WHERE o.suspect_severity = 'high') AS high
			FROM organization o WHERE o.is_suspect = true AND {ORG_STATUS}
		)
		SELECT us.total + os.total AS total_suspects,
			us.total AS users_count,
			os.total AS orgs_count,
			us.critical + os.critical AS critical_count,
			us.high + os.high AS high_count
		FROM us, os"#
	))
	.bind(status)
	.fetch_one(executor)
	.await
}
