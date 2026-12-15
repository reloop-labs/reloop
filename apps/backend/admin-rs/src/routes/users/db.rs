//! Every SQL query the users routes run. `LIKE` input is escaped
//! (`crate::extract::contains_pattern`); enum columns are read as text.

use std::collections::HashMap;

use chrono::NaiveDateTime;
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};

use super::models::*;
use crate::models::SuspectColumns;

/// The list filters, already validated.
#[derive(Debug, Default)]
pub struct UserFilters {
	/// `user.is_suspect = ..` (from `isSuspect`, or `status=suspect`).
	pub is_suspect: Option<bool>,
	/// `user.banned = ..` (`status=banned` / `status=active`).
	pub banned: Option<bool>,
	pub role: Option<String>,
	/// `%term%`, escaped.
	pub pattern: Option<String>,
	/// Search names only.
	pub name_only: bool,
}

/// The sort column, from a fixed list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserSort {
	Email,
	Name,
	CreatedAt,
}

impl UserSort {
	pub fn parse(sort_by: Option<&str>) -> Self {
		match sort_by {
			Some("email") => Self::Email,
			Some("name") => Self::Name,
			_ => Self::CreatedAt,
		}
	}

	fn column(self) -> &'static str {
		match self {
			Self::Email => "u.email",
			Self::Name => "u.name",
			Self::CreatedAt => "u.created_at",
		}
	}
}

fn push_filters(qb: &mut QueryBuilder<'_, Postgres>, filters: &UserFilters) {
	qb.push(" WHERE TRUE");
	if let Some(is_suspect) = filters.is_suspect {
		qb.push(" AND u.is_suspect = ").push_bind(is_suspect);
	}
	if let Some(banned) = filters.banned {
		// `banned` is nullable: NULL is neither banned nor active, as in TS.
		qb.push(" AND u.banned = ").push_bind(banned);
	}
	if let Some(role) = &filters.role {
		// Text comparison: an unknown role matches nothing (TS cast it to
		// the enum and failed with a 500).
		qb.push(" AND u.role::text = ").push_bind(role.clone());
	}
	if let Some(pattern) = &filters.pattern {
		if filters.name_only {
			qb.push(" AND u.name ILIKE ")
				.push_bind(pattern.clone())
				.push(" ESCAPE '\\'");
		} else {
			qb.push(" AND (u.email ILIKE ")
				.push_bind(pattern.clone())
				.push(" ESCAPE '\\' OR u.name ILIKE ")
				.push_bind(pattern.clone())
				.push(" ESCAPE '\\')");
		}
	}
}

pub async fn count_users(db: &PgPool, filters: &UserFilters) -> sqlx::Result<i64> {
	let mut qb = QueryBuilder::new(r#"SELECT count(*) FROM "user" u"#);
	push_filters(&mut qb, filters);
	qb.build_query_scalar().fetch_one(db).await
}

pub async fn list_users(
	db: &PgPool,
	filters: &UserFilters,
	sort: UserSort,
	ascending: bool,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<UserListRow>> {
	let mut qb = QueryBuilder::new(
		r#"SELECT u.id, u.name, u.email, u.image, u.role::text AS role, u.banned, u.ban_reason,
			u.email_verified, u.created_at, u.updated_at, u.is_suspect, u.suspect_reason,
			u.suspect_severity, u.suspect_category, u.suspect_updated_at, u.active_organization_id
		FROM "user" u"#,
	);
	push_filters(&mut qb, filters);
	let direction = if ascending { "ASC" } else { "DESC" };
	// `id` breaks ties so pages never repeat or skip a user.
	qb.push(format_args!(
		" ORDER BY {} {direction}, u.id {direction} LIMIT ",
		sort.column()
	))
	.push_bind(limit)
	.push(" OFFSET ")
	.push_bind(offset);
	qb.build_query_as().fetch_all(db).await
}

/// Organizations per user.
pub async fn membership_counts(
	db: &PgPool,
	user_ids: &[String],
) -> sqlx::Result<HashMap<String, i64>> {
	if user_ids.is_empty() {
		return Ok(HashMap::new());
	}
	let rows: Vec<(String, i64)> = sqlx::query_as(
		"SELECT user_id, count(*) FROM member WHERE user_id = ANY($1) GROUP BY user_id",
	)
	.bind(user_ids)
	.fetch_all(db)
	.await?;
	Ok(rows.into_iter().collect())
}

/// Organization names by id.
pub async fn organization_names(
	db: &PgPool,
	ids: &[String],
) -> sqlx::Result<HashMap<String, String>> {
	if ids.is_empty() {
		return Ok(HashMap::new());
	}
	let rows: Vec<(String, String)> =
		sqlx::query_as("SELECT id, name FROM organization WHERE id = ANY($1)")
			.bind(ids)
			.fetch_all(db)
			.await?;
	Ok(rows.into_iter().collect())
}

const USER_COLUMNS: &str = "id, name, email, image, role::text AS role, banned, ban_reason,
	ban_expires, email_verified, active_organization_id, created_at, updated_at, is_suspect,
	suspect_reason, suspect_severity, suspect_category, suspect_updated_at";

pub async fn find_user(db: &PgPool, user_id: &str) -> sqlx::Result<Option<UserRow>> {
	sqlx::query_as(&format!(
		r#"SELECT {USER_COLUMNS} FROM "user" WHERE id = $1"#
	))
	.bind(user_id)
	.fetch_optional(db)
	.await
}

pub async fn lock_user(conn: &mut PgConnection, user_id: &str) -> sqlx::Result<Option<UserRow>> {
	sqlx::query_as(&format!(
		r#"SELECT {USER_COLUMNS} FROM "user" WHERE id = $1 FOR UPDATE"#
	))
	.bind(user_id)
	.fetch_optional(conn)
	.await
}

pub async fn memberships(db: &PgPool, user_id: &str) -> sqlx::Result<Vec<MembershipRow>> {
	sqlx::query_as(
		r#"SELECT m.id AS member_id, m.role, m.created_at AS joined_at,
			o.id AS organization_id, o.name AS organization_name, o.slug AS organization_slug,
			o.status::text AS organization_status, o.billing_email,
			c.credits_remaining, c.credits_used, c.monthly_credits, c.prepaid_credits,
			c.prepaid_expires_at, p.plan_id::text AS plan_id
		FROM member m
		JOIN organization o ON o.id = m.organization_id
		LEFT JOIN organization_credits c ON c.organization_id = o.id
		LEFT JOIN organization_plan p ON p.organization_id = o.id
		WHERE m.user_id = $1
		ORDER BY m.created_at DESC"#,
	)
	.bind(user_id)
	.fetch_all(db)
	.await
}

/// Live domains per organization.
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

pub async fn support_conversations(
	db: &PgPool,
	user_id: &str,
) -> sqlx::Result<Vec<UserSupportConversation>> {
	sqlx::query_as(
		"SELECT id, status::text AS status, organization_id, last_message_at, last_message_preview,
			created_at
		FROM support_conversation
		WHERE user_id = $1
		ORDER BY last_message_at DESC
		LIMIT 30",
	)
	.bind(user_id)
	.fetch_all(db)
	.await
}

pub async fn api_keys(db: &PgPool, user_id: &str) -> sqlx::Result<Vec<UserApiKey>> {
	sqlx::query_as(
		"SELECT k.id, k.name, k.prefix, k.start, k.enabled, k.organization_id,
			o.name AS organization_name, k.request_count, k.last_request, k.expires_at, k.created_at
		FROM apikey k
		JOIN organization o ON o.id = k.organization_id
		WHERE k.user_id = $1
		ORDER BY k.created_at DESC
		LIMIT 50",
	)
	.bind(user_id)
	.fetch_all(db)
	.await
}

pub async fn set_user_suspect(
	conn: &mut PgConnection,
	user_id: &str,
	fields: &SuspectColumns<'_>,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE "user" SET is_suspect = $2, suspect_reason = $3, suspect_severity = $4,
			suspect_category = $5, suspect_updated_at = $6, updated_at = $6
		WHERE id = $1"#,
	)
	.bind(user_id)
	.bind(fields.is_suspect)
	.bind(fields.reason)
	.bind(fields.severity)
	.bind(fields.category)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// Flags (or clears) every organization the user belongs to; returns how
/// many.
pub async fn set_user_organizations_suspect(
	conn: &mut PgConnection,
	user_id: &str,
	fields: &SuspectColumns<'_>,
	now: NaiveDateTime,
) -> sqlx::Result<u64> {
	let done = sqlx::query(
		"UPDATE organization SET is_suspect = $2, suspect_reason = $3, suspect_severity = $4,
			suspect_category = $5, suspect_updated_at = $6, updated_at = $6
		WHERE id IN (SELECT organization_id FROM member WHERE user_id = $1)",
	)
	.bind(user_id)
	.bind(fields.is_suspect)
	.bind(fields.reason)
	.bind(fields.severity)
	.bind(fields.category)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(done.rows_affected())
}
