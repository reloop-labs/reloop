//! Who may see signing secrets or produce correctly signed events
//! (`privileged-actor.ts`).
//!
//! Anyone holding a webhook's signing secret, or able to make Reloop sign an
//! arbitrary body, can send requests the customer's endpoint accepts as
//! genuine. So reveal/rotate secret, setting a secret on update, trigger,
//! sign/send test events and replay are limited to:
//! - session/OAuth users whose organization role includes owner or admin,
//! - API keys without address restrictions (`api_key_scope` rows),
//! - internal service calls.
//!
//! Plain members and restricted keys can still manage and inspect webhooks.

use reloop_service::{
	ApiError, ApiResult,
	auth::{AuthContext, AuthType},
};
use sqlx::PgPool;

use crate::{db, errors};

/// Better Auth stores several roles comma-separated (`"member,admin"`).
pub fn role_is_owner_or_admin(role: Option<&str>) -> bool {
	role.is_some_and(|role| {
		role.split(',')
			.any(|part| matches!(part.trim(), "owner" | "admin"))
	})
}

/// What the check needs to look up, so tests can fake it.
pub trait PrivilegeLookups {
	async fn member_role(
		&self,
		user_id: &str,
		organization_id: &str,
	) -> sqlx::Result<Option<String>>;
	async fn api_key_restricted(&self, api_key_id: &str) -> sqlx::Result<bool>;
}

impl PrivilegeLookups for PgPool {
	async fn member_role(
		&self,
		user_id: &str,
		organization_id: &str,
	) -> sqlx::Result<Option<String>> {
		db::member_role(self, user_id, organization_id).await
	}

	async fn api_key_restricted(&self, api_key_id: &str) -> sqlx::Result<bool> {
		db::api_key_restricted(self, api_key_id).await
	}
}

/// Fails closed: an API-key request without a key id, or a lookup error, is
/// never privileged.
pub async fn is_privileged(ctx: &AuthContext, lookups: &impl PrivilegeLookups) -> ApiResult<bool> {
	match ctx.auth_type {
		AuthType::Internal => Ok(true),
		AuthType::Apikey => {
			let Some(api_key_id) = ctx.api_key_id.as_deref() else {
				return Ok(false);
			};
			let restricted = lookups
				.api_key_restricted(api_key_id)
				.await
				.map_err(ApiError::internal)?;
			Ok(!restricted)
		}
		AuthType::Session | AuthType::Oauth => {
			let Some(organization_id) = ctx.organization_id.as_deref() else {
				return Ok(false);
			};
			let role = lookups
				.member_role(&ctx.user_id, organization_id)
				.await
				.map_err(ApiError::internal)?;
			Ok(role_is_owner_or_admin(role.as_deref()))
		}
	}
}

/// 403 unless the caller may handle signing secrets / signed events.
/// `action` completes "can …" in the error.
pub async fn require_privileged(
	ctx: &AuthContext,
	lookups: &impl PrivilegeLookups,
	action: &str,
) -> ApiResult<()> {
	if is_privileged(ctx, lookups).await? {
		Ok(())
	} else {
		Err(errors::forbidden(action))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	struct Fake {
		role: Option<&'static str>,
		restricted: bool,
		fail: bool,
	}

	impl PrivilegeLookups for Fake {
		async fn member_role(&self, _: &str, _: &str) -> sqlx::Result<Option<String>> {
			if self.fail {
				return Err(sqlx::Error::PoolTimedOut);
			}
			Ok(self.role.map(str::to_string))
		}

		async fn api_key_restricted(&self, _: &str) -> sqlx::Result<bool> {
			if self.fail {
				return Err(sqlx::Error::PoolTimedOut);
			}
			Ok(self.restricted)
		}
	}

	fn ctx(auth_type: AuthType, api_key_id: Option<&str>) -> AuthContext {
		AuthContext {
			user_id: "u".into(),
			organization_id: Some("o".into()),
			platform_role: None,
			auth_type,
			api_key_id: api_key_id.map(Into::into),
		}
	}

	const fn fake(role: Option<&'static str>, restricted: bool) -> Fake {
		Fake {
			role,
			restricted,
			fail: false,
		}
	}

	#[test]
	fn roles() {
		assert!(role_is_owner_or_admin(Some("owner")));
		assert!(role_is_owner_or_admin(Some("member, admin")));
		assert!(!role_is_owner_or_admin(Some("member")));
		assert!(!role_is_owner_or_admin(Some("superadmin")));
		assert!(!role_is_owner_or_admin(None));
	}

	#[tokio::test]
	async fn matrix() {
		use AuthType::*;
		let cases = [
			(ctx(Internal, None), fake(None, true), true),
			(ctx(Session, None), fake(Some("owner"), false), true),
			(ctx(Oauth, None), fake(Some("admin"), false), true),
			(ctx(Session, None), fake(Some("member"), false), false),
			(ctx(Session, None), fake(None, false), false),
			(ctx(Apikey, Some("k")), fake(None, false), true),
			(ctx(Apikey, Some("k")), fake(None, true), false),
			(ctx(Apikey, None), fake(None, false), false),
		];
		for (ctx, lookups, expected) in cases {
			assert_eq!(
				is_privileged(&ctx, &lookups).await.unwrap(),
				expected,
				"{ctx:?}"
			);
		}
		let error = require_privileged(&ctx(Session, None), &fake(Some("member"), false), "x")
			.await
			.unwrap_err();
		assert_eq!(error.status, 403);
		assert!(error.body.why.unwrap().contains("can x."));
		// A failed lookup is an error, never a grant.
		let failing = Fake {
			role: Some("owner"),
			restricted: false,
			fail: true,
		};
		assert!(is_privileged(&ctx(Session, None), &failing).await.is_err());
	}
}
