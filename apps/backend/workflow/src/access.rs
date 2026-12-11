//! `fullAccess` (the TS `fullAccessMacro`): authenticate like `auth`, then
//! refuse an API key that has `api_key_scope` rows (a restricted key) with
//! 403. Sessions, OAuth tokens, internal calls and unrestricted keys pass.
//!
//! Every workflow route uses it: an automation can send from any domain of
//! the organization, tracking an event creates contacts and mails them, and
//! enrollments expose every email's content, so a key limited to one domain
//! may not touch any of it. `tests::every_route_requires_full_access`
//! checks that no handler takes the plain `Auth` extractor.

use std::sync::Arc;

use axum::{
	extract::{FromRef, FromRequestParts},
	http::request::Parts,
};
use reloop_service::{
	ApiError,
	auth::{Auth, AuthContext, Authenticator},
	scope::SenderScope,
};
use sqlx::PgPool;

use crate::errors;

/// An authenticated caller with an organization whose credential is not a
/// restricted API key.
pub struct FullAccess(pub AuthContext);

impl FullAccess {
	/// `Auth` guarantees an organization.
	pub fn organization_id(&self) -> &str {
		self.0.organization_id.as_deref().unwrap_or_default()
	}
}

/// 403 for a restricted key's scope; the decision, apart from the lookup.
pub fn check(scope: &SenderScope) -> Result<(), ApiError> {
	if scope.is_restricted() {
		Err(errors::restricted_key())
	} else {
		Ok(())
	}
}

impl<S> FromRequestParts<S> for FullAccess
where
	Arc<Authenticator>: FromRef<S>,
	PgPool: FromRef<S>,
	S: Send + Sync,
{
	type Rejection = ApiError;

	async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
		let Auth(ctx) = Auth::from_request_parts(parts, state).await?;
		// Any context carrying an API key id is checked; a lookup failure
		// fails closed (500), as the TS macro's thrown error did.
		let db = PgPool::from_ref(state);
		let scope = reloop_service::scope::for_caller(&db, &ctx)
			.await
			.map_err(ApiError::internal)?;
		check(&scope)?;
		Ok(Self(ctx))
	}
}

#[cfg(test)]
mod tests {
	use reloop_service::scope::ScopeEntry;

	use super::*;

	#[test]
	fn refuses_restricted_keys_with_403() {
		let restricted = SenderScope::from_entries([ScopeEntry {
			domain: "acme.test".into(),
			email: None,
			domain_deleted: false,
		}]);
		let error = check(&restricted).unwrap_err();
		assert_eq!(error.status.as_u16(), 403);
		assert_eq!(error.body.message, "This API key can't use automations");
		assert_eq!(error.body.link, "https://reloop.sh/docs/api-keys");
		// Every scoped domain deleted: still restricted.
		let gone = SenderScope::from_entries([ScopeEntry {
			domain: "gone.test".into(),
			email: None,
			domain_deleted: true,
		}]);
		assert!(check(&gone).is_err());
	}

	#[test]
	fn lets_sessions_and_unrestricted_keys_through() {
		assert!(check(&SenderScope::All).is_ok());
	}

	/// Like the TS "every workflow route opts in" test: no handler may
	/// authenticate with the plain `Auth` extractor.
	#[test]
	fn every_route_requires_full_access() {
		let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/routes");
		let mut stack = vec![dir];
		let mut handlers = 0;
		while let Some(dir) = stack.pop() {
			for entry in std::fs::read_dir(dir).unwrap() {
				let path = entry.unwrap().path();
				if path.is_dir() {
					stack.push(path);
					continue;
				}
				let source = std::fs::read_to_string(&path).unwrap();
				assert!(
					!source.contains("Auth(ctx)") && !source.contains("auth::Auth,"),
					"{} authenticates without FullAccess",
					path.display()
				);
				handlers += source.matches("access: FullAccess").count();
			}
		}
		// Every endpoint except the landing routes.
		assert_eq!(handlers, 17);
	}
}
