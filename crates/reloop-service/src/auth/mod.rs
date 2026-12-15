//! Request authentication, a port of `@reloop/auth/middleware`'s
//! `createAuthPlugin`. Each Elysia guard macro (`auth`, `authNoOrg`, ...) is
//! an axum extractor here; a handler takes the one it needs and gets a 401
//! `ApiError` otherwise.

pub mod apikey;
pub mod collab;
pub mod keys;
pub mod oauth;
pub mod session;
pub mod support;
pub mod user;

use std::sync::Arc;

use axum::{
	extract::{FromRef, FromRequestParts},
	http::{HeaderMap, request::Parts},
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use subtle::ConstantTimeEq;

use self::keys::{
	DEFAULT_SESSION_CACHE_TTL_SECONDS, INTERNAL_ORG_ID_HEADER, INTERNAL_SECRET_HEADER,
	INTERNAL_USER_ID_HEADER, SESSION_CACHE_REDIS_PREFIX, extract_api_key, header,
};
use crate::{
	cache::{Redis, RedisCache},
	config::{env_opt, sanitize_internal_secret},
	error::ApiError,
};

pub const PLATFORM_ADMIN_ROLE: &str = "super-admin";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthType {
	Session,
	Apikey,
	Internal,
	Oauth,
}

/// Who is calling. Serialized exactly like the TypeScript `AuthContext`, since
/// it is cached in Redis and read by both runtimes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthContext {
	pub user_id: String,
	pub organization_id: Option<String>,
	pub platform_role: Option<String>,
	pub auth_type: AuthType,
	#[serde(skip_serializing_if = "Option::is_none", default)]
	pub api_key_id: Option<String>,
}

pub struct AuthConfig {
	/// Public base URL; the auth service and OAuth issuer live under it.
	pub base_url: String,
	/// Session cache TTL in seconds.
	pub ttl: u64,
	pub internal_secret: Option<String>,
	/// Expected OAuth audience. Defaults to `<baseUrl>/mcp`.
	pub oauth_resource: Option<String>,
}

impl AuthConfig {
	pub fn new(base_url: impl Into<String>) -> Self {
		Self {
			base_url: base_url.into(),
			ttl: DEFAULT_SESSION_CACHE_TTL_SECONDS,
			internal_secret: None,
			oauth_resource: None,
		}
	}
}

pub struct Authenticator {
	base_url: String,
	ttl: u64,
	internal_secret: Option<String>,
	oauth_resource: Option<String>,
	session_cache: RedisCache,
	db: PgPool,
	http: reqwest::Client,
	jwks: oauth::JwksCache,
}

enum ApiKeyOutcome {
	Valid(AuthContext),
	Invalid,
	Absent,
}

/// Constant-time string equality for secrets.
pub fn timing_safe_eq(a: &str, b: &str) -> bool {
	a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

impl Authenticator {
	pub fn new(config: AuthConfig, redis: &Redis, db: PgPool) -> anyhow::Result<Self> {
		// Internal calls to the auth service may bypass the public edge.
		let base_url = env_opt("AUTH_INTERNAL_BASE_URL").unwrap_or(config.base_url);
		let http = crate::http::client()?;
		Ok(Self {
			base_url,
			ttl: config.ttl,
			internal_secret: sanitize_internal_secret(config.internal_secret),
			oauth_resource: config.oauth_resource,
			session_cache: redis.cache(SESSION_CACHE_REDIS_PREFIX, config.ttl),
			db,
			http,
			jwks: oauth::JwksCache::default(),
		})
	}

	pub fn resolve_internal(&self, headers: &HeaderMap) -> Option<AuthContext> {
		let secret = self.internal_secret.as_deref()?;
		let provided = header(headers, INTERNAL_SECRET_HEADER)?;
		if !timing_safe_eq(provided, secret) {
			return None;
		}
		let user_id = header(headers, INTERNAL_USER_ID_HEADER).filter(|v| !v.is_empty())?;
		let organization_id = header(headers, INTERNAL_ORG_ID_HEADER).filter(|v| !v.is_empty())?;
		Some(AuthContext {
			user_id: user_id.to_string(),
			organization_id: Some(organization_id.to_string()),
			platform_role: None,
			auth_type: AuthType::Internal,
			api_key_id: None,
		})
	}

	/// A present but invalid key is `Invalid`, so callers do not fall back to
	/// other credentials.
	async fn resolve_api_key(&self, headers: &HeaderMap) -> ApiKeyOutcome {
		let Some(api_key) = extract_api_key(headers) else {
			return ApiKeyOutcome::Absent;
		};
		match apikey::validate_api_key(&api_key, &self.session_cache, &self.db).await {
			Some(key) => ApiKeyOutcome::Valid(AuthContext {
				user_id: key.user_id,
				organization_id: Some(key.organization_id),
				platform_role: None,
				auth_type: AuthType::Apikey,
				api_key_id: Some(key.api_key_id),
			}),
			None => ApiKeyOutcome::Invalid,
		}
	}

	async fn resolve_session_headers(
		&self,
		headers: &HeaderMap,
		require_org: bool,
	) -> Option<AuthContext> {
		self.resolve_session(header(headers, "cookie"), require_org)
			.await
	}

	async fn resolve_session_or_api_key(
		&self,
		headers: &HeaderMap,
		require_org: bool,
	) -> Option<AuthContext> {
		match self.resolve_api_key(headers).await {
			ApiKeyOutcome::Valid(ctx) => return Some(ctx),
			ApiKeyOutcome::Invalid => return None,
			ApiKeyOutcome::Absent => {}
		}
		if let Some(ctx) = self.resolve_session_headers(headers, require_org).await {
			return Some(ctx);
		}
		self.resolve_oauth(headers).await
	}

	async fn resolve_api_key_or_internal(&self, headers: &HeaderMap) -> Option<AuthContext> {
		match self.resolve_api_key(headers).await {
			ApiKeyOutcome::Valid(ctx) => return Some(ctx),
			ApiKeyOutcome::Invalid => return None,
			ApiKeyOutcome::Absent => {}
		}
		if let Some(ctx) = self.resolve_internal(headers) {
			return Some(ctx);
		}
		self.resolve_oauth(headers).await
	}

	/// `auth`: API key, session or OAuth, with an active organization.
	pub async fn auth(&self, headers: &HeaderMap) -> Option<AuthContext> {
		self.resolve_session_or_api_key(headers, true)
			.await
			.filter(|ctx| ctx.organization_id.is_some())
	}

	/// `authSession`: session cookie only, with an active organization.
	pub async fn auth_session(&self, headers: &HeaderMap) -> Option<AuthContext> {
		self.resolve_session_headers(headers, true)
			.await
			.filter(|ctx| ctx.organization_id.is_some())
	}

	/// `authNoOrg`: internal, API key, session or OAuth; organization optional.
	pub async fn auth_no_org(&self, headers: &HeaderMap) -> Option<AuthContext> {
		if let Some(ctx) = self.resolve_internal(headers) {
			return Some(ctx);
		}
		self.resolve_session_or_api_key(headers, false).await
	}

	/// `authKey`: API key only.
	pub async fn auth_key(&self, headers: &HeaderMap) -> Option<AuthContext> {
		match self.resolve_api_key(headers).await {
			ApiKeyOutcome::Valid(ctx) => Some(ctx),
			_ => None,
		}
	}

	/// `authInternal`: service-to-service calls only.
	pub fn auth_internal(&self, headers: &HeaderMap) -> Option<AuthContext> {
		self.resolve_internal(headers)
	}

	/// `authKeyInternal`: API key, internal or OAuth.
	pub async fn auth_key_internal(&self, headers: &HeaderMap) -> Option<AuthContext> {
		self.resolve_api_key_or_internal(headers)
			.await
			.filter(|ctx| ctx.organization_id.is_some())
	}

	/// `resolveApiKeyInternalOrSession` (the mail service's `auth` macro):
	/// API key, then internal secret, then session, then OAuth; an active
	/// organization required. A present but invalid API key stops the chain.
	pub async fn auth_key_internal_or_session(&self, headers: &HeaderMap) -> Option<AuthContext> {
		match self.resolve_api_key(headers).await {
			ApiKeyOutcome::Valid(ctx) => return Some(ctx),
			ApiKeyOutcome::Invalid => return None,
			ApiKeyOutcome::Absent => {}
		}
		if let Some(ctx) = self.resolve_internal(headers) {
			return Some(ctx);
		}
		if let Some(ctx) = self
			.resolve_session_headers(headers, true)
			.await
			.filter(|ctx| ctx.organization_id.is_some())
		{
			return Some(ctx);
		}
		self.resolve_oauth(headers)
			.await
			.filter(|ctx| ctx.organization_id.is_some())
	}

	/// `authAdmin`: a platform admin's session.
	pub async fn auth_admin(&self, headers: &HeaderMap) -> Option<AuthContext> {
		self.resolve_session_headers(headers, false)
			.await
			.filter(|ctx| ctx.platform_role.as_deref() == Some(PLATFORM_ADMIN_ROLE))
	}
}

macro_rules! guard {
	($(#[$doc:meta])* $name:ident, |$auth:ident, $headers:ident| $resolve:expr, $reject:expr) => {
		$(#[$doc])*
		pub struct $name(pub AuthContext);

		impl<S> FromRequestParts<S> for $name
		where
			Arc<Authenticator>: FromRef<S>,
			S: Send + Sync,
		{
			type Rejection = ApiError;

			async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
				let $auth = Arc::<Authenticator>::from_ref(state);
				let $headers = &parts.headers;
				$resolve.map(Self).ok_or_else(|| $reject)
			}
		}
	};
}

guard!(
	/// Elysia `auth`.
	Auth,
	|a, h| a.auth(h).await,
	ApiError::unauthenticated()
);
guard!(
	/// Elysia `authSession`.
	AuthSession,
	|a, h| a.auth_session(h).await,
	ApiError::unauthenticated()
);
guard!(
	/// Elysia `authNoOrg`.
	AuthNoOrg,
	|a, h| a.auth_no_org(h).await,
	ApiError::unauthenticated()
);
guard!(
	/// Elysia `authKey`.
	AuthKey,
	|a, h| a.auth_key(h).await,
	ApiError::unauthenticated()
);
guard!(
	/// Elysia `authInternal`.
	AuthInternal,
	|a, h| a.auth_internal(h),
	ApiError::unauthenticated()
);
guard!(
	/// Elysia `authKeyInternal`.
	AuthKeyInternal,
	|a, h| a.auth_key_internal(h).await,
	ApiError::unauthenticated()
);
guard!(
	/// `resolveApiKeyInternalOrSession` (mail's `auth`).
	AuthKeyInternalOrSession,
	|a, h| a.auth_key_internal_or_session(h).await,
	ApiError::unauthenticated()
);
guard!(
	/// Elysia `authAdmin`.
	AuthAdmin,
	|a, h| a.auth_admin(h).await,
	ApiError::new(401, "Unauthorized access")
		.why("Platform admin privileges are required")
		.fix("Sign in with a platform admin account")
);

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn auth_context_matches_typescript_json() {
		let ctx = AuthContext {
			user_id: "u".into(),
			organization_id: None,
			platform_role: None,
			auth_type: AuthType::Session,
			api_key_id: None,
		};
		assert_eq!(
			serde_json::to_string(&ctx).unwrap(),
			r#"{"userId":"u","organizationId":null,"platformRole":null,"authType":"session"}"#
		);
	}

	#[test]
	fn constant_time_eq() {
		assert!(timing_safe_eq("abc", "abc"));
		assert!(!timing_safe_eq("abc", "abd"));
		assert!(!timing_safe_eq("abc", "abcd"));
	}
}
