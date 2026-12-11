//! API key scope for campaigns (`lib/campaign/scope.ts`), on top of
//! `reloop_service::scope`.
//!
//! A key with `api_key_scope` rows may only use the listed domains or exact
//! addresses. For campaigns that means:
//! - create / update / send / schedule / resume / test need a from address
//!   inside the scope, else 403 ([`ScopeExt::require_from`]);
//! - a campaign whose from address is outside the scope does not exist for
//!   the key (404), and the list filters such campaigns out in SQL
//!   (`SenderScope::push_address_filter`).
//!
//! Sessions, OAuth tokens, internal calls and unrestricted keys see
//! everything.

pub use reloop_service::scope::{SenderScope as CampaignScope, normalize_address};
use reloop_service::{ApiError, ApiResult, auth::AuthContext};
use sqlx::PgPool;

use crate::errors;

pub trait ScopeExt {
	/// `assertFromInScope`: 403 when a restricted key uses `from_email`.
	fn require_from(&self, from_email: &str) -> ApiResult<()>;
}

impl ScopeExt for CampaignScope {
	fn require_from(&self, from_email: &str) -> ApiResult<()> {
		if self.allows_address(from_email) {
			Ok(())
		} else {
			Err(errors::from_out_of_scope(&normalize_address(from_email)))
		}
	}
}

/// The caller's scope (`loadCallerScope`).
pub async fn load(db: &PgPool, ctx: &AuthContext) -> ApiResult<CampaignScope> {
	reloop_service::scope::for_caller(db, ctx)
		.await
		.map_err(ApiError::internal)
}

#[cfg(test)]
mod tests {
	use reloop_service::scope::ScopeEntry;

	use super::*;

	fn restricted() -> CampaignScope {
		CampaignScope::from_entries([
			ScopeEntry {
				domain: "acme.test".into(),
				email: None,
				domain_deleted: false,
			},
			ScopeEntry {
				domain: "other.test".into(),
				email: Some("billing@other.test".into()),
				domain_deleted: false,
			},
		])
	}

	#[test]
	fn unrestricted_allows_everything_even_empty() {
		assert!(CampaignScope::All.require_from("").is_ok());
	}

	#[test]
	fn out_of_scope_is_403_naming_the_normalized_address() {
		let scope = restricted();
		assert!(scope.require_from(" Hi@Acme.test").is_ok());
		assert!(scope.require_from("billing@other.test").is_ok());
		let error = scope.require_from(" X@Other.test ").unwrap_err();
		assert_eq!(error.status.as_u16(), 403);
		assert!(error.body.why.unwrap().contains("\"x@other.test\""));
		let error = scope.require_from("").unwrap_err();
		assert!(error.body.why.unwrap().contains("needs a from address"));
	}
}
