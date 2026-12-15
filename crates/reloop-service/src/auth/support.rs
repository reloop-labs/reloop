//! `authSupport`: the guard on the support chat (REST and WebSocket). A
//! session cookie only, organization optional, for any signed-in user; the
//! handler branches on [`SupportAuth::is_platform_admin`]
//! (`resolveSupportSession`).
//!
//! A cached session is used as is (no profile); a cache miss asks the auth
//! service and also returns the user's email, name and image.
//!
//! Unlike the TypeScript resolver, a cached session is checked against the
//! `user` row's ban like every other guard, so a banned user cannot keep
//! chatting (or, for a banned admin, reading every thread) for the cache TTL.

use std::sync::Arc;

use axum::{
	extract::{FromRef, FromRequestParts},
	http::{HeaderMap, request::Parts},
};

use super::{
	AuthContext, AuthType, Authenticator, PLATFORM_ADMIN_ROLE,
	keys::{extract_session_token, header, session_token_cache_key},
	session::{CachedContext, SessionProfile},
	user::is_user_banned,
};
use crate::error::ApiError;

/// Who is using support chat. `profile` is empty when the session came from
/// the cache, as in TS.
#[derive(Debug, Clone)]
pub struct SupportAuth {
	pub ctx: AuthContext,
	pub is_platform_admin: bool,
	pub profile: SessionProfile,
}

impl SupportAuth {
	fn new(ctx: AuthContext, profile: SessionProfile) -> Self {
		Self {
			is_platform_admin: is_platform_admin(&ctx),
			ctx,
			profile,
		}
	}
}

/// Whether the context belongs to a platform admin (`super-admin`).
pub fn is_platform_admin(ctx: &AuthContext) -> bool {
	ctx.platform_role.as_deref() == Some(PLATFORM_ADMIN_ROLE)
}

/// A cached context usable for support: a session's (an API key's cached
/// context never is).
fn cached_session(cached: CachedContext) -> Option<AuthContext> {
	cached
		.normalize()
		.filter(|ctx| ctx.auth_type == AuthType::Session)
}

impl Authenticator {
	/// `resolveSupportSession`: the session behind the request's cookie, with
	/// or without an active organization.
	pub async fn auth_support(&self, headers: &HeaderMap) -> Option<SupportAuth> {
		let cookie = header(headers, "cookie")?;
		if let Some(token) = extract_session_token(Some(cookie)) {
			let key = session_token_cache_key(&token);
			if let Some(ctx) = self
				.session_cache
				.get::<CachedContext>(&key)
				.await
				.and_then(cached_session)
			{
				if is_user_banned(&self.db, &ctx.user_id).await {
					self.session_cache.delete(&key).await;
					return None;
				}
				return Some(SupportAuth::new(ctx, SessionProfile::default()));
			}
		}
		let (ctx, profile) = self
			.resolve_session_with_profile(Some(cookie), false)
			.await?;
		Some(SupportAuth::new(ctx, profile))
	}
}

/// The 401 `authSupport` answers with.
pub fn support_unauthorized() -> ApiError {
	ApiError::new(401, "Unauthorized access")
		.why("A signed-in session is required for support chat")
		.fix("Sign in to your Reloop account and retry")
}

/// Elysia `authSupport`: 401 unless [`Authenticator::auth_support`] resolves.
pub struct AuthSupport(pub SupportAuth);

impl<S> FromRequestParts<S> for AuthSupport
where
	Arc<Authenticator>: FromRef<S>,
	S: Send + Sync,
{
	type Rejection = ApiError;

	async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
		let auth = Arc::<Authenticator>::from_ref(state);
		auth.auth_support(&parts.headers)
			.await
			.map(Self)
			.ok_or_else(support_unauthorized)
	}
}

#[cfg(test)]
mod tests {
	use axum::response::IntoResponse;

	use super::*;

	fn cached(json: &str) -> CachedContext {
		serde_json::from_str(json).unwrap()
	}

	#[test]
	fn only_cached_sessions_count() {
		let session = cached_session(cached(
			r#"{"userId":"u","organizationId":null,"platformRole":"super-admin","authType":"session"}"#,
		))
		.unwrap();
		assert_eq!(session.user_id, "u");
		assert!(is_platform_admin(&session));

		assert!(
			cached_session(cached(
				r#"{"userId":"u","organizationId":"o","platformRole":null,"authType":"apikey","apiKeyId":"k"}"#,
			))
			.is_none()
		);
		assert!(cached_session(cached(r#"{"authType":"session"}"#)).is_none());
	}

	#[test]
	fn platform_admin_flag_needs_the_exact_role() {
		let mut ctx = cached_session(cached(
			r#"{"userId":"u","organizationId":"o","platformRole":"admin","authType":"session"}"#,
		))
		.unwrap();
		assert!(!SupportAuth::new(ctx.clone(), SessionProfile::default()).is_platform_admin);
		ctx.platform_role = Some(PLATFORM_ADMIN_ROLE.into());
		assert!(SupportAuth::new(ctx, SessionProfile::default()).is_platform_admin);
	}

	#[tokio::test]
	async fn rejection_matches_typescript() {
		let response = support_unauthorized().into_response();
		assert_eq!(response.status(), 401);
		let body = axum::body::to_bytes(response.into_body(), usize::MAX)
			.await
			.unwrap();
		let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
		assert_eq!(body["message"], "Unauthorized access");
		assert_eq!(
			body["why"],
			"A signed-in session is required for support chat"
		);
		assert_eq!(body["fix"], "Sign in to your Reloop account and retry");
	}
}
