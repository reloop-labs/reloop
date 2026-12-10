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
const JWKS_STALE_LIMIT: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OAuthTokenCacheEntry {
	user_id: String,
	organization_id: String,
	expires_at_ms: i64,
	client_id: String,
	issued_at_seconds: i64,
}

/// Remote JWKS, cached for 10 minutes and refetched on an unknown `kid`, like
/// `jose`'s `createRemoteJWKSet`. At most one fetch per URL runs at a time and
/// attempts (failed ones too) are at least 30 seconds apart, so a slow or
/// down auth service never queues requests behind it. While a refresh is
/// pending or failing, keys from the last good fetch (up to an hour old)
/// keep working.
#[derive(Default)]
pub struct JwksCache {
	entries: Mutex<HashMap<String, JwksEntry>>,
}

#[derive(Default)]
struct JwksEntry {
	set: Option<(JwkSet, Instant)>,
	attempted_at: Option<Instant>,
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

		let stale = {
			let mut entries = self.entries.lock().await;
			let entry = entries.entry(url.to_string()).or_default();
			if let Some((set, fetched_at)) = &entry.set
				&& fetched_at.elapsed() < JWKS_MAX_AGE
				&& let Some(jwk) = find(set)
			{
				return Some(jwk);
			}
			let stale = entry
				.set
				.as_ref()
				.filter(|(_, fetched_at)| fetched_at.elapsed() < JWKS_STALE_LIMIT)
				.and_then(|(set, _)| find(set));
			if entry
				.attempted_at
				.is_some_and(|at| at.elapsed() < JWKS_COOLDOWN)
			{
				return stale;
			}
			entry.attempted_at = Some(Instant::now());
			stale
		};

		// The lock is released while fetching.
		let Some(set) = Self::fetch(http, url).await else {
			return stale;
		};
		let jwk = find(&set);
		let mut entries = self.entries.lock().await;
		entries.entry(url.to_string()).or_default().set = Some((set, Instant::now()));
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

/// Verifies an access token's signature (against the issuer's JWKS), issuer,
/// audience and lifetime, returning its claims.
async fn verify_jwt(
	http: &reqwest::Client,
	jwks: &JwksCache,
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
	let jwk = jwks
		.key(http, &format!("{issuer}/jwks"), header.kid.as_deref())
		.await?;
	// A key that declares its algorithm may only verify that algorithm.
	if let Some(key_alg) = jwk.common.key_algorithm
		&& serde_json::to_value(key_alg).ok() != serde_json::to_value(header.alg).ok()
	{
		return None;
	}
	let key = DecodingKey::from_jwk(&jwk).ok()?;
	let mut validation = Validation::new(header.alg);
	validation.set_issuer(&[issuer]);
	validation.set_audience(&[audience]);
	// Stricter than `jose`'s defaults: a token without an expiry would
	// never stop working.
	validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
	validation.leeway = 0;
	validation.validate_nbf = true;
	decode::<Map<String, Value>>(token, &key, &validation)
		.ok()
		.map(|data| data.claims)
}

impl Authenticator {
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
		let claims = verify_jwt(&self.http, &self.jwks, &token, &issuer, &audience).await?;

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

	mod verify {
		use jsonwebtoken::{EncodingKey, Header, encode};
		use serde_json::json;

		use super::super::*;

		const PRIVATE_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgyEaqDaz0xP6ffUAN
1x+i5Jpo0xHO4sgpe4Rp0QlMzU+hRANCAAQVSnudLt5/mNdkX8MPYzOsxhX7PYKC
trGyBWUqfVfe3fqGgxhTtwPVRQQwAOPBqcaVmYUEqNbsdg+cvonBBoE6
-----END PRIVATE KEY-----
";
		const AUD: &str = "https://reloop.test/mcp";

		/// Serves `jwks` at `/api/auth/v1/jwks` and returns the issuer URL.
		async fn issuer_serving(jwks: Value) -> String {
			let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
			let addr = listener.local_addr().unwrap();
			let app = axum::Router::new().route(
				"/api/auth/v1/jwks",
				axum::routing::get(move || {
					let jwks = jwks.clone();
					async move { axum::Json(jwks) }
				}),
			);
			tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
			format!("http://{addr}/api/auth/v1")
		}

		fn jwk(alg: &str) -> Value {
			json!({ "keys": [{
				"kty": "EC", "crv": "P-256", "kid": "k1", "alg": alg, "use": "sig",
				"x": "FUp7nS7ef5jXZF_DD2MzrMYV-z2CgraxsgVlKn1X3t0",
				"y": "-oaDGFO3A9VFBDAA48GpxpWZhQSo1ux2D5y-icEGgTo",
			}]})
		}

		fn sign(claims: Value) -> String {
			let mut header = Header::new(Algorithm::ES256);
			header.kid = Some("k1".into());
			let key = EncodingKey::from_ec_pem(PRIVATE_KEY.as_bytes()).unwrap();
			encode(&header, &claims, &key).unwrap()
		}

		fn claims(issuer: &str) -> Value {
			let now = chrono::Utc::now().timestamp();
			json!({ "sub": "u1", "iss": issuer, "aud": AUD, "iat": now, "exp": now + 600, "org_id": "org1", "azp": "c1" })
		}

		async fn verify(issuer: &str, token: &str) -> Option<Map<String, Value>> {
			verify_jwt(
				&reqwest::Client::new(),
				&JwksCache::default(),
				token,
				issuer,
				AUD,
			)
			.await
		}

		#[tokio::test]
		async fn a_failing_jwks_endpoint_is_not_hammered() {
			use std::sync::{
				Arc,
				atomic::{AtomicUsize, Ordering},
			};
			let hits = Arc::new(AtomicUsize::new(0));
			let counter = hits.clone();
			let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
			let addr = listener.local_addr().unwrap();
			let app = axum::Router::new().route(
				"/api/auth/v1/jwks",
				axum::routing::get(move || {
					counter.fetch_add(1, Ordering::SeqCst);
					async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }
				}),
			);
			tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
			let issuer = format!("http://{addr}/api/auth/v1");

			let (http, jwks) = (reqwest::Client::new(), JwksCache::default());
			let token = sign(claims(&issuer));
			for _ in 0..5 {
				assert!(
					verify_jwt(&http, &jwks, &token, &issuer, AUD)
						.await
						.is_none()
				);
			}
			assert_eq!(
				hits.load(Ordering::SeqCst),
				1,
				"failed fetches must respect the cooldown"
			);
		}

		#[tokio::test]
		async fn accepts_a_valid_token() {
			let issuer = issuer_serving(jwk("ES256")).await;
			let token = sign(claims(&issuer));
			let verified = verify(&issuer, &token).await.expect("valid token");
			assert_eq!(verified["sub"], "u1");
		}

		#[tokio::test]
		async fn rejects_bad_claims() {
			let issuer = issuer_serving(jwk("ES256")).await;
			let now = chrono::Utc::now().timestamp();
			let cases = [
				("no exp", {
					let mut c = claims(&issuer);
					c.as_object_mut().unwrap().remove("exp");
					c
				}),
				("expired", {
					let mut c = claims(&issuer);
					c["exp"] = json!(now - 10);
					c
				}),
				("wrong audience", {
					let mut c = claims(&issuer);
					c["aud"] = json!("https://evil.test/mcp");
					c
				}),
				("wrong issuer", {
					let mut c = claims(&issuer);
					c["iss"] = json!("https://evil.test/api/auth/v1");
					c
				}),
				("no sub", {
					let mut c = claims(&issuer);
					c.as_object_mut().unwrap().remove("sub");
					c
				}),
				("not yet valid", {
					let mut c = claims(&issuer);
					c["nbf"] = json!(now + 600);
					c
				}),
			];
			for (name, claims) in cases {
				assert!(
					verify(&issuer, &sign(claims)).await.is_none(),
					"{name} was accepted"
				);
			}
		}

		#[tokio::test]
		async fn rejects_forged_and_mismatched_tokens() {
			let issuer = issuer_serving(jwk("ES256")).await;
			let token = sign(claims(&issuer));

			// Tampered payload, original signature.
			let parts: Vec<&str> = token.split('.').collect();
			let mut forged_claims = claims(&issuer);
			forged_claims["sub"] = json!("admin");
			let forged_payload = jsonwebtoken::encode(
				&Header::new(Algorithm::HS256),
				&forged_claims,
				&EncodingKey::from_secret(b"x"),
			)
			.unwrap();
			let forged = format!(
				"{}.{}.{}",
				parts[0],
				forged_payload.split('.').nth(1).unwrap(),
				parts[2]
			);
			assert!(
				verify(&issuer, &forged).await.is_none(),
				"tampered payload accepted"
			);

			// HMAC token (algorithm confusion) is refused outright.
			let hmac = encode(
				&Header::new(Algorithm::HS256),
				&claims(&issuer),
				&EncodingKey::from_secret(b"x"),
			)
			.unwrap();
			assert!(verify(&issuer, &hmac).await.is_none(), "HS256 accepted");

			// The key declares another algorithm.
			let mismatched = issuer_serving(jwk("ES384")).await;
			assert!(
				verify(&mismatched, &sign(claims(&mismatched)))
					.await
					.is_none(),
				"alg mismatch accepted"
			);

			// Unknown key id.
			let mut header = Header::new(Algorithm::ES256);
			header.kid = Some("other".into());
			let other_kid = encode(
				&header,
				&claims(&issuer),
				&EncodingKey::from_ec_pem(PRIVATE_KEY.as_bytes()).unwrap(),
			)
			.unwrap();
			assert!(
				verify(&issuer, &other_kid).await.is_none(),
				"unknown kid accepted"
			);
		}
	}
}
