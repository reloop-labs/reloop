//! The platform-admin audit log (`utils/audit.ts`): one `admin_audit_log`
//! row per admin action.
//!
//! Write the row in the transaction that makes the change, so the change and
//! its audit row commit together: an action that cannot be audited must not
//! happen (`withAdminAudit`). Reads, and actions whose side effect lives
//! outside Postgres, write it on the pool *before* the side effect, so a
//! failed insert aborts the action.
//!
//! ```ignore
//! let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
//! let row = db::update_something(&mut *tx, ..).await.map_err(ApiError::internal)?;
//! AdminAuditEntry::new(&ctx.user_id, "domain.block", "domain")
//!     .resource(&domain_id)
//!     .organization(&row.organization_id)
//!     .metadata(json!({ "reason": reason }))
//!     .write(&mut *tx)
//!     .await
//!     .map_err(ApiError::internal)?;
//! tx.commit().await.map_err(ApiError::internal)?;
//! ```

use chrono::{NaiveDateTime, Timelike, Utc};
use serde_json::Value;
use sqlx::PgExecutor;

/// One admin action. `action` is `<resource>.<verb>` as in TS, e.g.
/// `organization.suspend`, `startup_application.approved`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminAuditEntry {
	/// `None` for automatic actions (abuse auto-restriction); readers show
	/// them as `system`.
	pub actor_user_id: Option<String>,
	pub action: String,
	pub resource_type: String,
	pub resource_id: Option<String>,
	pub organization_id: Option<String>,
	pub metadata: Option<Value>,
}

impl AdminAuditEntry {
	pub fn new(
		actor_user_id: impl Into<String>,
		action: impl Into<String>,
		resource_type: impl Into<String>,
	) -> Self {
		Self {
			actor_user_id: Some(actor_user_id.into()),
			action: action.into(),
			resource_type: resource_type.into(),
			resource_id: None,
			organization_id: None,
			metadata: None,
		}
	}

	/// An action the platform took on its own, with no admin behind it.
	pub fn system(action: impl Into<String>, resource_type: impl Into<String>) -> Self {
		Self {
			actor_user_id: None,
			action: action.into(),
			resource_type: resource_type.into(),
			resource_id: None,
			organization_id: None,
			metadata: None,
		}
	}

	pub fn resource(mut self, resource_id: impl Into<String>) -> Self {
		self.resource_id = Some(resource_id.into());
		self
	}

	pub fn organization(mut self, organization_id: impl Into<String>) -> Self {
		self.organization_id = Some(organization_id.into());
		self
	}

	/// Optional variant of [`Self::organization`].
	pub fn organization_opt(mut self, organization_id: Option<impl Into<String>>) -> Self {
		self.organization_id = organization_id.map(Into::into);
		self
	}

	pub fn metadata(mut self, metadata: Value) -> Self {
		self.metadata = Some(metadata);
		self
	}

	/// [`write_admin_audit`].
	pub async fn write<'e>(&self, executor: impl PgExecutor<'e>) -> sqlx::Result<String> {
		write_admin_audit(executor, self).await
	}
}

/// `aal_<cuid2>`, as drizzle's `$defaultFn` generated it.
pub fn new_audit_id() -> String {
	format!("aal_{}", cuid2::create_id())
}

/// Now, in UTC with millisecond precision (`timestamp` columns hold UTC).
pub fn now_millis() -> NaiveDateTime {
	let now = Utc::now().naive_utc();
	now.with_nanosecond(now.nanosecond() / 1_000_000 * 1_000_000)
		.unwrap_or(now)
}

/// `writeAdminAudit`: inserts the row and returns its id. Pass the open
/// transaction (`&mut *tx`) as `executor` when the action writes to
/// Postgres, else the pool (`&state.db`).
pub async fn write_admin_audit<'e>(
	executor: impl PgExecutor<'e>,
	entry: &AdminAuditEntry,
) -> sqlx::Result<String> {
	let id = new_audit_id();
	sqlx::query(
		r#"INSERT INTO admin_audit_log
			(id, actor_user_id, action, resource_type, resource_id, organization_id, metadata, created_at)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8)"#,
	)
	.bind(&id)
	.bind(&entry.actor_user_id)
	.bind(&entry.action)
	.bind(&entry.resource_type)
	.bind(&entry.resource_id)
	.bind(&entry.organization_id)
	.bind(entry.metadata.as_ref().map(sqlx::types::Json))
	.bind(now_millis())
	.execute(executor)
	.await?;
	Ok(id)
}

/// Replaces the metadata of an audit row written earlier in the same
/// transaction, once the outcome is known (sending-ips `notify-owner`).
pub async fn set_admin_audit_metadata<'e>(
	executor: impl PgExecutor<'e>,
	audit_id: &str,
	metadata: &Value,
) -> sqlx::Result<()> {
	sqlx::query("UPDATE admin_audit_log SET metadata = $2 WHERE id = $1")
		.bind(audit_id)
		.bind(sqlx::types::Json(metadata))
		.execute(executor)
		.await?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn builds_entries() {
		let entry = AdminAuditEntry::new("u1", "domain.block", "domain")
			.resource("dom_1")
			.organization_opt(Some("org_1"))
			.metadata(json!({ "reason": "spam" }));
		assert_eq!(entry.resource_id.as_deref(), Some("dom_1"));
		assert_eq!(entry.organization_id.as_deref(), Some("org_1"));
		assert_eq!(entry.metadata, Some(json!({ "reason": "spam" })));
		let bare = AdminAuditEntry::new("u1", "x.y", "x").organization_opt(None::<String>);
		assert_eq!(bare.organization_id, None);
		assert_eq!(bare.actor_user_id.as_deref(), Some("u1"));
		assert_eq!(AdminAuditEntry::system("x.y", "x").actor_user_id, None);
	}

	#[test]
	fn ids_and_timestamps() {
		assert!(new_audit_id().starts_with("aal_"));
		assert_eq!(now_millis().nanosecond() % 1_000_000, 0);
	}
}
