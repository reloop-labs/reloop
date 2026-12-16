//! Every SQL query the service runs. All read-only.

use sqlx::PgPool;

use crate::models::{ApiKeyRow, DomainRow, Recipient};

/// Organization roles that get operational mail (domain verified,
/// reputation, quota): they can act on it. Plain members see the dashboard.
pub const NOTIFIED_ROLES: [&str; 2] = ["owner", "admin"];

/// An API key with its creator.
pub async fn api_key_with_user(db: &PgPool, api_key_id: &str) -> sqlx::Result<Option<ApiKeyRow>> {
	sqlx::query_as(
		r#"SELECT k.name, k.prefix, k.created_at, k.organization_id,
		          u.name AS user_name, u.email AS user_email
		   FROM apikey k
		   JOIN "user" u ON u.id = k.user_id
		   WHERE k.id = $1
		   LIMIT 1"#,
	)
	.bind(api_key_id)
	.fetch_optional(db)
	.await
}

/// A live domain of `organization_id`.
pub async fn domain_in_organization(
	db: &PgPool,
	domain_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<DomainRow>> {
	sqlx::query_as(
		r#"SELECT domain, is_sending_email_enabled, is_receiving_email_enabled,
		          is_click_tracking_enabled, is_open_tracking_enabled
		   FROM domain
		   WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL
		   LIMIT 1"#,
	)
	.bind(domain_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

pub async fn organization_name(db: &PgPool, organization_id: &str) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(r#"SELECT name FROM organization WHERE id = $1 LIMIT 1"#)
		.bind(organization_id)
		.fetch_optional(db)
		.await
}

/// An organization's current abuse restriction.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Restriction {
	pub name: String,
	pub restricted_at: chrono::DateTime<chrono::Utc>,
	pub restriction_message: Option<String>,
}

/// The organization's restriction, or `None` when it is not restricted
/// (lifted already, or never).
pub async fn organization_restriction(
	db: &PgPool,
	organization_id: &str,
) -> sqlx::Result<Option<Restriction>> {
	sqlx::query_as(
		r#"SELECT name, restricted_at, restriction_message
		   FROM organization
		   WHERE id = $1 AND restricted_at IS NOT NULL
		   LIMIT 1"#,
	)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Current owners and admins of an organization.
pub async fn owners_and_admins(db: &PgPool, organization_id: &str) -> sqlx::Result<Vec<Recipient>> {
	sqlx::query_as(
		r#"SELECT u.email, u.name
		   FROM member m
		   JOIN "user" u ON u.id = m.user_id
		   WHERE m.organization_id = $1 AND m.role = ANY($2)
		   ORDER BY m.created_at, u.id"#,
	)
	.bind(organization_id)
	.bind(NOTIFIED_ROLES.as_slice())
	.fetch_all(db)
	.await
}

/// The member of `organization_id` with this email (case-insensitive), if
/// any: mail that names a recipient in its payload only goes to members.
pub async fn member_by_email(
	db: &PgPool,
	organization_id: &str,
	email: &str,
) -> sqlx::Result<Option<Recipient>> {
	sqlx::query_as(
		r#"SELECT u.email, u.name
		   FROM member m
		   JOIN "user" u ON u.id = m.user_id
		   WHERE m.organization_id = $1 AND lower(u.email) = lower($2)
		   LIMIT 1"#,
	)
	.bind(organization_id)
	.bind(email)
	.fetch_optional(db)
	.await
}
