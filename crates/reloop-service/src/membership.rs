//! Organization membership (`member` table, written by better-auth).
//!
//! Files and exports belong to the organization: check membership directly
//! when a session reaches something of an organization it may not have
//! active, rather than trusting the session's active organization.

use sqlx::PgExecutor;

/// Whether `user_id` is a member of `organization_id`, in any role.
pub async fn is_member<'c>(
	db: impl PgExecutor<'c>,
	user_id: &str,
	organization_id: &str,
) -> sqlx::Result<bool> {
	if user_id.is_empty() || organization_id.is_empty() {
		return Ok(false);
	}
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM member WHERE user_id = $1 AND organization_id = $2)",
	)
	.bind(user_id)
	.bind(organization_id)
	.fetch_one(db)
	.await
}
