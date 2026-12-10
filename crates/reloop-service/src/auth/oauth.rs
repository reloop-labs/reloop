//! OAuth access-token auth, a port of `resolve-oauth-auth.ts`. Tokens are
//! JWTs from the auth service, verified against its JWKS. Every grant is
//! bound to one organization through the `org_id` claim.

use std::{
	collections::HashMap,
	time::{Duration, Instant},
};

use axum::http::HeaderMap;
use chrono::Utc;
use jsonwebtoken::{
	Algorithm, DecodingKey, Validation, decode, decode_header,
	jwk::{Jwk, JwkSet},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::Mutex;

use super::keys::{OAUTH_ORG_CLAIM, header, oauth_grant_revocation_key, sha256_hex, strip_bearer};
use super::user::is_banned;
use super::{AuthContext, AuthType, Authenticator};

const OAUTH_TOKEN_MAX_LENGTH: usize = 8192;
const OAUTH_CACHE_TTL_SECONDS: i64 = 300;
const JWKS_MAX_AGE: Duration = Duration::from_secs(600);
const JWKS_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OAuthTokenCacheEntry {
	user_id: String,
	organization_id: String,
	expires_at_ms: i64,
	client_id: String,
	issued_at_seconds: i64,
}

/// Remote JWKS with the same refresh posture as `jose`'s
/// `createRemoteJWKSet`: cached for 10 minutes, refetched on an unknown `kid`
/// at most every 30 seconds.
#[derive(Default)]
pub struct JwksCache {
	sets: Mutex<HashMap<String, (JwkSet, Instant)>>,
}

impl JwksCache {
	async fn fetch(http: &reqwest::Client, url: &str) -> Option<JwkSet> {
		http.get(url)
			.send()
			.await
			.ok()?
			.error_for_status()
			.ok()?
			.json()
			.await
			.ok()
	}

	async fn key(&self, http: &reqwest::Client, url: &str, kid: Option<&str>) -> Option<Jwk> {
		let find = |set: &JwkSet| match kid {
			Some(kid) => set.find(kid).cloned(),
			None if set.keys.len() == 1 => set.keys.first().cloned(),
			None => None,
		};
		let mut sets = self.sets.lock().await;
		if let Some((set, fetched_at)) = sets.get(url) {
			let fresh = fetched_at.elapsed() < JWKS_MAX_AGE;
			if fresh && let Some(jwk) = find(set) {
				return Some(jwk);
			}
			if fresh && fetched_at.elapsed() < JWKS_COOLDOWN {
				return None;
			}
		}
		let set = Self::fetch(http, url).await?;
		let jwk = find(&set);
		sets.insert(url.to_string(), (set, Instant::now()));
		jwk
	}
}

fn is_jwt_shape(value: &str) -> bool {
	let parts: Vec<&str> = value.split('.').collect();
	parts.len() == 3
		&& parts.iter().all(|part| {
			!part.is_empty()
				&& part
					.bytes()
					.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
		})
}

pub fn extract_oauth_token(headers: &HeaderMap) -> Option<String> {
	let token = strip_bearer(header(headers, "authorization")?);
	if token.is_empty() || token.len() > OAUTH_TOKEN_MAX_LENGTH || !is_jwt_shape(&token) {
		return None;
	}
	Some(token)
}

pub fn oauth_issuer(base_url: &str) -> String {
	format!("{}/api/auth/v1", base_url.trim_end_matches('/'))
}

pub fn oauth_resource(base_url: &str, override_resource: Option<&str>) -> String {
	match override_resource.map(str::trim).filter(|r| !r.is_empty()) {
		Some(resource) => resource.to_string(),
		None => format!("{}/mcp", base_url.trim_end_matches('/')),
	}
}

/// A token is bound to one organization; `x-organization-id` may not point it
/// at another.
fn conflicts_with_binding(headers: &HeaderMap, organization_id: &str) -> bool {
	header(headers, "x-organization-id")
		.map(str::trim)
		.filter(|requested| !requested.is_empty())
		.is_some_and(|requested| requested != organization_id)
}

fn claim_str<'a>(claims: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
	claims.get(name)?.as_str().filter(|s| !s.is_empty())
}

impl Authenticator {
	async fn verify_jwt(
		&self,
		token: &str,
		issuer: &str,
		audience: &str,
	) -> Option<Map<String, Value>> {
		let header = decode_header(token).ok()?;
		if matches!(
			header.alg,
			Algorithm::HS256 | Algorithm::HS384 | Algorithm::HS512
		) {
			return None;
		}
		let jwk = self
			.jwks
			.key(&self.http, &format!("{issuer}/jwks"), header.kid.as_deref())
			.await?;
		let key = DecodingKey::from_jwk(&jwk).ok()?;
		let mut validation = Validation::new(header.alg);
		validation.set_issuer(&[issuer]);
		validation.set_audience(&[audience]);
		validation.set_required_spec_claims::<&str>(&[]);
		validation.leeway = 0;
		validation.validate_nbf = true;
		decode::<Map<String, Value>>(token, &key, &validation)
			.ok()
			.map(|data| data.claims)
	}

	/// True when the grant was disconnected after the token was issued.
	async fn is_grant_revoked(
		&self,
		user_id: &str,
		client_id: &str,
		organization_id: &str,
		issued_at_seconds: i64,
	) -> bool {
		let key = oauth_grant_revocation_key(user_id, client_id, organization_id);
		self.session_cache
			.get::<f64>(&key)
			.await
			.is_some_and(|revoked_at| (issued_at_seconds as f64) <= revoked_at)
	}

	/// The account's platform role, when it exists, is not banned and is a
	/// member of the organization.
	async fn active_member_role(&self, user_id: &str, organization_id: &str) -> Option<String> {
		let row: Option<(String, Option<bool>, Option<chrono::NaiveDateTime>)> =
			sqlx::query_as(r#"SELECT role::text, banned, ban_expires FROM "user" WHERE id = $1"#)
				.bind(user_id)
				.fetch_optional(&self.db)
				.await
				.ok()
				.flatten();
		let (role, banned, ban_expires) = row?;
		if is_banned(banned, ban_expires) {
			return None;
		}
		let member: Option<(i32,)> = sqlx::query_as(
			"SELECT 1 FROM member WHERE user_id = $1 AND organization_id = $2 LIMIT 1",
		)
		.bind(user_id)
		.bind(organization_id)
		.fetch_optional(&self.db)
		.await
		.ok()
		.flatten();
		member.map(|_| role)
	}

	pub async fn resolve_oauth(&self, headers: &HeaderMap) -> Option<AuthContext> {
		let token = extract_oauth_token(headers)?;
		let cache_key = format!("oauth:token:{}", sha256_hex(&token));

		if let Some(cached) = self
			.session_cache
			.get::<OAuthTokenCacheEntry>(&cache_key)
			.await
		{
			let valid = cached.expires_at_ms > Utc::now().timestamp_millis()
				&& !cached.organization_id.is_empty()
				&& !cached.client_id.is_empty()
				&& !self
					.is_grant_revoked(
						&cached.user_id,
						&cached.client_id,
						&cached.organization_id,
						cached.issued_at_seconds,
					)
					.await;
			if !valid {
				self.session_cache.delete(&cache_key).await;
				return None;
			}
			if conflicts_with_binding(headers, &cached.organization_id) {
				return None;
			}
			let Some(role) = self
				.active_member_role(&cached.user_id, &cached.organization_id)
				.await
			else {
				self.session_cache.delete(&cache_key).await;
				return None;
			};
			return Some(AuthContext {
				user_id: cached.user_id,
				organization_id: Some(cached.organization_id),
				platform_role: Some(role),
				auth_type: AuthType::Oauth,
				api_key_id: None,
			});
		}

		let issuer = oauth_issuer(&self.base_url);
		let audience = oauth_resource(&self.base_url, self.oauth_resource.as_deref());
		let claims = self.verify_jwt(&token, &issuer, &audience).await?;

		let user_id = claim_str(&claims, "sub")?.to_string();
		let organization_id = claim_str(&claims, OAUTH_ORG_CLAIM)?.to_string();
		let client_id = claim_str(&claims, "azp")
			.or_else(|| claim_str(&claims, "client_id"))?
			.to_string();
		let issued_at_seconds = claims.get("iat")?.as_f64()? as i64;
		if self
			.is_grant_revoked(&user_id, &client_id, &organization_id, issued_at_seconds)
			.await
			|| conflicts_with_binding(headers, &organization_id)
		{
			return None;
		}
		let role = self.active_member_role(&user_id, &organization_id).await?;

		let now_ms = Utc::now().timestamp_millis();
		let expires_at_ms = claims
			.get("exp")
			.and_then(Value::as_f64)
			.map(|exp| (exp * 1000.0) as i64)
			.unwrap_or(now_ms + 60_000);
		let ttl = ((expires_at_ms - now_ms) / 1000).clamp(1, OAUTH_CACHE_TTL_SECONDS);
		let entry = OAuthTokenCacheEntry {
			user_id: user_id.clone(),
			organization_id: organization_id.clone(),
			expires_at_ms,
			client_id,
			issued_at_seconds,
		};
		self.session_cache
			.set(&cache_key, &entry, Some(ttl as u64))
			.await;

		Some(AuthContext {
			user_id,
			organization_id: Some(organization_id),
			platform_role: Some(role),
			auth_type: AuthType::Oauth,
			api_key_id: None,
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn token_shape_and_extraction() {
		let mut headers = HeaderMap::new();
		headers.insert("authorization", "Bearer aaa.bbb.ccc".parse().unwrap());
		assert_eq!(extract_oauth_token(&headers), Some("aaa.bbb.ccc".into()));
		headers.insert("authorization", "Bearer rl_prod_abc".parse().unwrap());
		assert_eq!(extract_oauth_token(&headers), None);
	}

	#[test]
	fn issuer_and_resource() {
		assert_eq!(
			oauth_issuer("https://reloop.sh/"),
			"https://reloop.sh/api/auth/v1"
		);
		assert_eq!(
			oauth_resource("https://reloop.sh", None),
			"https://reloop.sh/mcp"
		);
		assert_eq!(oauth_resource("https://reloop.sh", Some(" x ")), "x");
	}

	#[test]
	fn org_binding() {
		let mut headers = HeaderMap::new();
		assert!(!conflicts_with_binding(&headers, "org_a"));
		headers.insert("x-organization-id", "org_b".parse().unwrap());
		assert!(conflicts_with_binding(&headers, "org_a"));
		assert!(!conflicts_with_binding(&headers, "org_b"));
	}
}
