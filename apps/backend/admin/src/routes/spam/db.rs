//! Every SQL query the spam routes run.

use chrono::NaiveDateTime;
use sqlx::{FromRow, PgConnection, PgExecutor};

/// Orgs scored per list request; keeps the 7-day aggregate bounded.
pub const MAX_CANDIDATES: i64 = 500;

/// `organization`'s columns the report shows.
#[derive(Debug, Clone, FromRow)]
pub struct OrgRow {
	pub id: String,
	pub name: String,
	pub slug: String,
	pub status: String,
	pub is_suspect: bool,
	pub created_at: NaiveDateTime,
}

const ORG_COLUMNS: &str = "id, name, slug, status::text AS status, is_suspect, created_at";

pub async fn find_org<'e>(
	executor: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Option<OrgRow>> {
	sqlx::query_as(&format!(
		"SELECT {ORG_COLUMNS} FROM organization WHERE id = $1 LIMIT 1"
	))
	.bind(organization_id)
	.fetch_optional(executor)
	.await
}

/// Organizations among `ids`, whatever their status (the abuse queue
/// scores restricted, i.e. suspended, organizations too).
pub async fn orgs_by_ids<'e>(
	executor: impl PgExecutor<'e>,
	ids: &[String],
) -> sqlx::Result<Vec<OrgRow>> {
	sqlx::query_as(&format!(
		"SELECT {ORG_COLUMNS} FROM organization WHERE id = ANY($1)"
	))
	.bind(ids)
	.fetch_all(executor)
	.await
}

/// Active organizations among `ids`.
pub async fn active_orgs<'e>(
	executor: impl PgExecutor<'e>,
	ids: &[String],
) -> sqlx::Result<Vec<OrgRow>> {
	sqlx::query_as(&format!(
		"SELECT {ORG_COLUMNS} FROM organization WHERE id = ANY($1) AND status = 'active'"
	))
	.bind(ids)
	.fetch_all(executor)
	.await
}

/// Candidates for the risk list: the busiest senders of the last 7 days
/// and the newest organizations, [`MAX_CANDIDATES`] each.
pub async fn candidate_ids<'e>(
	executor: impl PgExecutor<'e>,
	since_7d: NaiveDateTime,
) -> sqlx::Result<Vec<String>> {
	sqlx::query_scalar(
		r#"(SELECT organization_id FROM email_log
			WHERE created_at >= $1
			GROUP BY organization_id
			ORDER BY count(*) DESC
			LIMIT $2)
		UNION
		(SELECT id FROM organization
			WHERE created_at > $1
			ORDER BY created_at DESC
			LIMIT $2)"#,
	)
	.bind(since_7d)
	.bind(MAX_CANDIDATES)
	.fetch_all(executor)
	.await
}

#[derive(Debug, Clone, FromRow)]
pub struct SendStats {
	pub organization_id: String,
	pub sent: i64,
	pub bounced: i64,
	pub complaints: i64,
	pub sent_24h: i64,
}

pub async fn send_stats<'e>(
	executor: impl PgExecutor<'e>,
	ids: &[String],
	since_7d: NaiveDateTime,
	since_24h: NaiveDateTime,
) -> sqlx::Result<Vec<SendStats>> {
	sqlx::query_as(
		r#"SELECT organization_id,
			count(*) AS sent,
			count(*) FILTER (WHERE status = 'bounced') AS bounced,
			count(*) FILTER (WHERE status = 'spam') AS complaints,
			count(*) FILTER (WHERE created_at >= $3) AS sent_24h
		FROM email_log
		WHERE organization_id = ANY($1) AND created_at >= $2
		GROUP BY organization_id"#,
	)
	.bind(ids)
	.bind(since_7d)
	.bind(since_24h)
	.fetch_all(executor)
	.await
}

#[derive(Debug, Clone, FromRow)]
pub struct BlockStats {
	pub organization_id: String,
	pub total: i64,
	pub active: i64,
}

pub async fn block_stats<'e>(
	executor: impl PgExecutor<'e>,
	ids: &[String],
	now: NaiveDateTime,
) -> sqlx::Result<Vec<BlockStats>> {
	sqlx::query_as(
		r#"SELECT organization_id,
			count(*) AS total,
			count(*) FILTER (WHERE released_at IS NULL AND expires_at > $2) AS active
		FROM org_sending_block
		WHERE organization_id = ANY($1)
		GROUP BY organization_id"#,
	)
	.bind(ids)
	.bind(now)
	.fetch_all(executor)
	.await
}

#[derive(Debug, Clone, FromRow)]
pub struct DomainRow {
	pub organization_id: String,
	pub domain: String,
	pub status: String,
	pub registered_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
}

/// Live (not deleted) domains of `ids`.
pub async fn domains<'e>(
	executor: impl PgExecutor<'e>,
	ids: &[String],
) -> sqlx::Result<Vec<DomainRow>> {
	sqlx::query_as(
		r#"SELECT organization_id, domain, status::text AS status, registered_at, created_at
		FROM domain
		WHERE organization_id = ANY($1) AND deleted_at IS NULL
		ORDER BY created_at, id"#,
	)
	.bind(ids)
	.fetch_all(executor)
	.await
}

/// Members a spam block may ban: never a platform admin (an admin who
/// joined the org to investigate would lock the platform out of its own
/// console) and never the acting admin.
pub async fn bannable_member_ids<'e>(
	executor: impl PgExecutor<'e>,
	organization_id: &str,
	actor_user_id: &str,
) -> sqlx::Result<Vec<String>> {
	sqlx::query_scalar(
		r#"SELECT m.user_id FROM member m
		JOIN "user" u ON u.id = m.user_id
		WHERE m.organization_id = $1
			AND u.role::text <> 'super-admin'
			AND u.id <> $2"#,
	)
	.bind(organization_id)
	.bind(actor_user_id)
	.fetch_all(executor)
	.await
}

pub async fn member_ids<'e>(
	executor: impl PgExecutor<'e>,
	organization_id: &str,
) -> sqlx::Result<Vec<String>> {
	sqlx::query_scalar("SELECT user_id FROM member WHERE organization_id = $1")
		.bind(organization_id)
		.fetch_all(executor)
		.await
}

/// Locks the organization row for the block / unblock and returns its
/// current status, or `None` when it is gone.
pub async fn lock_org_status(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar("SELECT status::text FROM organization WHERE id = $1 FOR UPDATE")
		.bind(organization_id)
		.fetch_optional(conn)
		.await
}

pub async fn suspend_org_for_spam(
	conn: &mut PgConnection,
	organization_id: &str,
	reason: &str,
	severity: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE organization SET
			status = 'suspended', is_suspect = true, suspect_reason = $2,
			suspect_severity = $3, suspect_category = 'spam',
			suspect_updated_at = $4, updated_at = $4
		WHERE id = $1"#,
	)
	.bind(organization_id)
	.bind(reason)
	.bind(severity)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

pub async fn ban_users_for_spam(
	conn: &mut PgConnection,
	user_ids: &[String],
	reason: &str,
	suspect_reason: &str,
	severity: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE "user" SET
			banned = true, ban_reason = $2, is_suspect = true, suspect_reason = $3,
			suspect_severity = $4, suspect_category = 'spam', suspect_updated_at = $5
		WHERE id = ANY($1)"#,
	)
	.bind(user_ids)
	.bind(reason)
	.bind(suspect_reason)
	.bind(severity)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

pub async fn reactivate_org(
	conn: &mut PgConnection,
	organization_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE organization SET
			status = 'active', is_suspect = false, suspect_reason = NULL,
			suspect_severity = NULL, suspect_category = NULL,
			suspect_updated_at = $2, updated_at = $2
		WHERE id = $1"#,
	)
	.bind(organization_id)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// Releases the organization's active reputation pauses; returns how many.
pub async fn release_sending_blocks(
	conn: &mut PgConnection,
	organization_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<u64> {
	let result = sqlx::query(
		r#"UPDATE org_sending_block SET released_at = $2
		WHERE organization_id = $1 AND released_at IS NULL AND expires_at > $2"#,
	)
	.bind(organization_id)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(result.rows_affected())
}

pub async fn unban_users(
	conn: &mut PgConnection,
	user_ids: &[String],
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		r#"UPDATE "user" SET
			banned = false, ban_reason = NULL, is_suspect = false, suspect_reason = NULL,
			suspect_severity = NULL, suspect_category = NULL, suspect_updated_at = $2
		WHERE id = ANY($1)"#,
	)
	.bind(user_ids)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}
