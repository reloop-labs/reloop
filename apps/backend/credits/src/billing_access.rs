//! Who may spend the organization's money, a port of `lib/billing-access.ts`.
//! Roles that hold `billing: ["update"]` (owner, admin) may start checkouts,
//! buy credits and open the Polar portal; plain members may not.
//!
//! Call [`require_billing_manager`] in the handler at the point the TS
//! controller called `assertCanManageBilling` (after the plan / pack and
//! `billing_disabled` checks, before any Polar call), so error precedence
//! stays the same.

use reloop_service::{ApiError, ApiResult, auth::AuthContext};
use sqlx::PgPool;

use crate::errors;

/// Better Auth stores several roles comma-separated (`"admin,member"`).
pub fn is_billing_manager_role(role: Option<&str>) -> bool {
	role.unwrap_or_default()
		.split(',')
		.any(|part| matches!(part.trim(), "owner" | "admin"))
}

/// `memberRoleFromDb`: the user's role in the organization, if a member.
pub async fn member_role(
	db: &PgPool,
	organization_id: &str,
	user_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"SELECT role FROM member WHERE organization_id = $1 AND user_id = $2 LIMIT 1",
	)
	.bind(organization_id)
	.bind(user_id)
	.fetch_optional(db)
	.await
}

/// `assertCanManageBilling`: 403 unless the caller is an owner or admin of
/// its active organization (500 when the lookup fails).
pub async fn require_billing_manager(db: &PgPool, ctx: &AuthContext) -> ApiResult<()> {
	let Some(organization_id) = ctx.organization_id.as_deref() else {
		return Err(ApiError::unauthenticated());
	};
	let role = member_role(db, organization_id, &ctx.user_id)
		.await
		.map_err(ApiError::internal)?;
	if is_billing_manager_role(role.as_deref()) {
		Ok(())
	} else {
		Err(errors::billing_forbidden())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn owners_and_admins_manage_billing() {
		assert!(is_billing_manager_role(Some("owner")));
		assert!(is_billing_manager_role(Some("admin")));
		assert!(is_billing_manager_role(Some("member, admin")));
		assert!(!is_billing_manager_role(Some("member")));
		assert!(!is_billing_manager_role(Some("administrator")));
		assert!(!is_billing_manager_role(Some("")));
		assert!(!is_billing_manager_role(None));
	}
}
