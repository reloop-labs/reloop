//! `authCollab`: the guard on the collaborative-editing WebSocket. Same
//! credentials as `auth` (API key, then session, then OAuth; an active
//! organization required), and for a session also the user's profile, which
//! the editor shows next to their cursor (`resolveCollabAuth`).
//!
//! The profile is fetched from the auth service on every call (the shared
//! session cache has no profile), so use this on the upgrade only. Re-check
//! an open socket with [`Authenticator::auth`], which is cached.

use std::sync::Arc;

use axum::{
	extract::{FromRef, FromRequestParts},
	http::{HeaderMap, request::Parts},
};

use super::{ApiKeyOutcome, AuthContext, Authenticator, keys::header, session::SessionProfile};
use crate::error::ApiError;

/// Who opened the socket. `profile` is empty for API keys and OAuth tokens,
/// as in TS.
#[derive(Debug, Clone)]
pub struct CollabAuth {
	pub ctx: AuthContext,
	pub profile: SessionProfile,
}

impl Authenticator {
	/// `resolveCollabAuth`. A present but invalid API key fails without
	/// falling back to the cookie, like every other guard.
	pub async fn auth_collab(&self, headers: &HeaderMap) -> Option<CollabAuth> {
		match self.resolve_api_key(headers).await {
			ApiKeyOutcome::Valid(ctx) => {
				return ctx.organization_id.is_some().then(|| CollabAuth {
					ctx,
					profile: SessionProfile::default(),
				});
			}
			ApiKeyOutcome::Invalid => return None,
			ApiKeyOutcome::Absent => {}
		}
		if let Some((ctx, profile)) = self
			.resolve_session_with_profile(header(headers, "cookie"), true)
			.await
			&& ctx.organization_id.is_some()
		{
			return Some(CollabAuth { ctx, profile });
		}
		let ctx = self.resolve_oauth(headers).await?;
		ctx.organization_id.is_some().then(|| CollabAuth {
			ctx,
			profile: SessionProfile::default(),
		})
	}
}

/// Elysia `authCollab`: 401 unless [`Authenticator::auth_collab`] resolves.
pub struct AuthCollab(pub CollabAuth);

impl<S> FromRequestParts<S> for AuthCollab
where
	Arc<Authenticator>: FromRef<S>,
	S: Send + Sync,
{
	type Rejection = ApiError;

	async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
		let auth = Arc::<Authenticator>::from_ref(state);
		auth.auth_collab(&parts.headers)
			.await
			.map(Self)
			.ok_or_else(ApiError::unauthenticated)
	}
}
