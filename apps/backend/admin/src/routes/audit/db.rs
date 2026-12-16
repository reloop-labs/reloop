//! Every SQL query the audit routes run.

use chrono::NaiveDateTime;
use serde::Serialize;
use serde_json::Value;
use sqlx::{FromRow, PgPool};
use utoipa::ToSchema;

/// `AdminModel.auditItem`: one `admin_audit_log` row with its actor.
#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuditItem {
	pub id: String,
	pub actor_user_id: String,
	pub actor_email: Option<String>,
	pub actor_name: Option<String>,
	pub action: String,
	pub resource_type: String,
	pub resource_id: Option<String>,
	pub organization_id: Option<String>,
	pub metadata: Option<Value>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

pub async fn count_audit(db: &PgPool) -> sqlx::Result<i64> {
	sqlx::query_scalar("SELECT count(*) FROM admin_audit_log")
		.fetch_one(db)
		.await
}

/// Newest first; `id` breaks ties so pages never repeat or skip a row.
pub async fn list_audit(db: &PgPool, limit: i64, offset: i64) -> sqlx::Result<Vec<AuditItem>> {
	sqlx::query_as(
		r#"SELECT a.id, COALESCE(a.actor_user_id, 'system') AS actor_user_id, u.email AS actor_email, u.name AS actor_name,
			a.action, a.resource_type, a.resource_id, a.organization_id, a.metadata, a.created_at
		FROM admin_audit_log a
		LEFT JOIN "user" u ON u.id = a.actor_user_id
		ORDER BY a.created_at DESC, a.id DESC
		LIMIT $1 OFFSET $2"#,
	)
	.bind(limit)
	.bind(offset)
	.fetch_all(db)
	.await
}
