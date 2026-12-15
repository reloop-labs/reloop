//! Session-cookie auth, a port of `@reloop/auth/middleware/session`.
//! Sessions are resolved by the auth service's `get-session` endpoint and
//! cached briefly in Redis under the same keys the Bun services use, so
//! logout eviction there applies here.

use serde::Deserialize;

use super::keys::{extract_session_token, session_token_cache_key, session_user_index_key};
use super::user::is_user_banned;
use super::{AuthContext, AuthType, Authenticator};

#[derive(Debug, Deserialize)]
struct SessionUser {
	id: Option<String>,
	role: Option<String>,
	#[serde(default)]
	email: Option<String>,
	#[serde(default)]
	name: Option<String>,
	#[serde(default)]
	image: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionRecord {
	active_organization_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GetSessionBody {
	user: Option<SessionUser>,
	session: Option<SessionRecord>,
}

struct FetchedUser {
	id: String,
	role: Option<String>,
	active_organization_id: Option<String>,
	profile: SessionProfile,
}

/// The signed-in user's display details, from the auth service's
/// `get-session` (`resolveSessionWithProfile`). Only sessions have one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionProfile {
	pub email: Option<String>,
	pub name: Option<String>,
	pub image: Option<String>,
}

/// Cached context as written by any service. Validated field by field the
/// way `normalizeCachedContext` does, rather than trusted wholesale.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CachedContext {
	user_id: Option<String>,
	organization_id: Option<String>,
	platform_role: Option<String>,
	auth_type: Option<String>,
	api_key_id: Option<String>,
}

impl CachedContext {
	pub(super) fn normalize(self) -> Option<AuthContext> {
		let user_id = self.user_id.filter(|id| !id.is_empty())?;
		let auth_type = match self.auth_type.as_deref() {
			Some("session") => AuthType::Session,
			Some("apikey") => AuthType::Apikey,
			Some("internal") => AuthType::Internal,
			Some("oauth") => AuthType::Oauth,
			_ => return None,
		};
		Some(AuthContext {
			user_id,
			organization_id: self.organization_id,
			platform_role: self.platform_role,
			auth_type,
			api_key_id: self.api_key_id.filter(|id| !id.is_empty()),
		})
	}
}

impl Authenticator {
	async fn fetch_get_session(&self, cookie: &str) -> Option<FetchedUser> {
		let url = format!(
			"{}/api/auth/v1/get-session",
			self.base_url.trim_end_matches('/')
		);
		let response = self
			.http
			.get(url)
			.header("content-type", "application/json")
			.header("cookie", cookie)
			.send()
			.await
			.ok()?;
		if !response.status().is_success() {
			return None;
		}
		let body: Option<GetSessionBody> = response.json().await.ok()?;
		let body = body?;
		let user = body.user?;
		let id = user.id.filter(|id| !id.is_empty())?;
		Some(FetchedUser {
			id,
			role: user.role,
			active_organization_id: body.session.and_then(|s| s.active_organization_id),
			profile: SessionProfile {
				email: user.email,
				name: user.name,
				image: user.image,
			},
		})
	}

	async fn add_token_to_user_index(&self, user_id: &str, token: &str) {
		let key = session_user_index_key(user_id);
		let mut tokens: Vec<String> = self.session_cache.get(&key).await.unwrap_or_default();
		if !tokens.iter().any(|t| t == token) {
			tokens.push(token.to_string());
		}
		self.session_cache.set(&key, &tokens, Some(self.ttl)).await;
	}

	pub async fn resolve_session(
		&self,
		cookie: Option<&str>,
		require_org: bool,
	) -> Option<AuthContext> {
		let cookie = cookie?;
		let token = extract_session_token(Some(cookie))?;
		let cache_key = session_token_cache_key(&token);

		if let Some(cached) = self.session_cache.get::<CachedContext>(&cache_key).await {
			let ctx = cached.normalize()?;
			if require_org && ctx.organization_id.is_none() {
				return None;
			}
			// Banned users must not authenticate via a cached session.
			if is_user_banned(&self.db, &ctx.user_id).await {
				self.session_cache.delete(&cache_key).await;
				return None;
			}
			return Some(ctx);
		}

		let fetched = self.fetch_get_session(cookie).await?;
		if is_user_banned(&self.db, &fetched.id).await {
			return None;
		}
		if require_org && fetched.active_organization_id.is_none() {
			return None;
		}

		let ctx = AuthContext {
			user_id: fetched.id,
			organization_id: fetched.active_organization_id,
			platform_role: fetched.role,
			auth_type: AuthType::Session,
			api_key_id: None,
		};
		self.session_cache
			.set(&cache_key, &ctx, Some(self.ttl))
			.await;
		self.add_token_to_user_index(&ctx.user_id, &token).await;
		Some(ctx)
	}

	/// `resolveSessionWithProfile`: a session plus the user's email, name and
	/// image. The shared cache holds no profile, so this always asks the auth
	/// service; it then writes the lean cache entry like
	/// [`Self::resolve_session`], so the next plain `auth` call is a hit.
	pub async fn resolve_session_with_profile(
		&self,
		cookie: Option<&str>,
		require_org: bool,
	) -> Option<(AuthContext, SessionProfile)> {
		let cookie = cookie?;
		let token = extract_session_token(Some(cookie))?;
		let fetched = self.fetch_get_session(cookie).await?;
		if is_user_banned(&self.db, &fetched.id).await {
			return None;
		}
		if require_org && fetched.active_organization_id.is_none() {
			return None;
		}
		let ctx = AuthContext {
			user_id: fetched.id,
			organization_id: fetched.active_organization_id,
			platform_role: fetched.role,
			auth_type: AuthType::Session,
			api_key_id: None,
		};
		self.session_cache
			.set(&session_token_cache_key(&token), &ctx, Some(self.ttl))
			.await;
		self.add_token_to_user_index(&ctx.user_id, &token).await;
		Some((ctx, fetched.profile))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn normalizes_cached_context() {
		let ok: CachedContext = serde_json::from_str(
			r#"{"userId":"u","organizationId":null,"platformRole":null,"authType":"session"}"#,
		)
		.unwrap();
		let ctx = ok.normalize().unwrap();
		assert_eq!(ctx.user_id, "u");
		assert_eq!(ctx.organization_id, None);

		let bad: CachedContext =
			serde_json::from_str(r#"{"userId":"u","authType":"root"}"#).unwrap();
		assert!(bad.normalize().is_none());
	}
}
