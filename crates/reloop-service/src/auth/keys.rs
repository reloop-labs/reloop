//! Header parsing and Redis key formulas shared with `@reloop/auth`.

use std::sync::LazyLock;

use axum::http::HeaderMap;
use regex::Regex;
use sha2::{Digest, Sha256};

pub const INTERNAL_SECRET_HEADER: &str = "x-internal-secret";
pub const INTERNAL_USER_ID_HEADER: &str = "x-user-id";
pub const INTERNAL_ORG_ID_HEADER: &str = "x-organization-id";

/// Redis prefix of the session / credential cache (`reloop-session`).
pub const SESSION_CACHE_REDIS_PREFIX: &str = "reloop-session";
pub const DEFAULT_SESSION_CACHE_TTL_SECONDS: u64 = 5;

pub const API_KEY_PREFIX: &str = "rl_prod";
/// Legitimate keys are ~35 chars; larger values are rejected before hashing.
pub const API_KEY_MAX_LENGTH: usize = 128;
pub const API_KEY_MIN_LENGTH: usize = API_KEY_PREFIX.len() + 1 + 16;

pub const OAUTH_ORG_CLAIM: &str = "org_id";

pub fn session_token_cache_key(token: &str) -> String {
	format!("session:token:{token}")
}

pub fn session_user_index_key(user_id: &str) -> String {
	format!("session:user:{user_id}")
}

pub fn api_key_credential_cache_key(hashed_key: &str) -> String {
	format!("apikey:v1:{hashed_key}")
}

pub fn api_key_credential_id_index_key(api_key_id: &str) -> String {
	format!("apikey:v1:id:{api_key_id}")
}

pub fn oauth_grant_revocation_key(user_id: &str, client_id: &str, organization_id: &str) -> String {
	format!("oauth:revoked:{user_id}:{client_id}:{organization_id}")
}

pub fn sha256_hex(value: &str) -> String {
	hex::encode(Sha256::digest(value.as_bytes()))
}

pub fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
	headers.get(name).and_then(|value| value.to_str().ok())
}

static SESSION_COOKIE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"(?:^|;\s*)(?:__Secure-|__Host-)?reloop\.session_token=([^;]+)").unwrap()
});

static BEARER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^Bearer\s+").unwrap());

/// Pulls the bare session token from a Cookie header. Better Auth names the
/// cookie `reloop.session_token` (with `__Secure-` / `__Host-` on HTTPS) and
/// its value is `token.signature`; caches are keyed by the bare token.
pub fn extract_session_token(cookie: Option<&str>) -> Option<String> {
	let raw = SESSION_COOKIE.captures(cookie?)?.get(1)?.as_str();
	let decoded = percent_encoding::percent_decode_str(raw)
		.decode_utf8()
		.ok()?;
	let token = decoded.split('.').next().unwrap_or_default();
	(!token.is_empty()).then(|| token.to_string())
}

pub fn strip_bearer(value: &str) -> String {
	BEARER.replace(value, "").trim().to_string()
}

/// Candidate API key from `x-api-key` or `Authorization: Bearer`. Oversize
/// values are treated as absent so they never reach hashing.
pub fn extract_api_key(headers: &HeaderMap) -> Option<String> {
	let from_api_key = header(headers, "x-api-key")
		.map(str::trim)
		.unwrap_or_default();
	let raw = if from_api_key.is_empty() {
		header(headers, "authorization")
			.map(strip_bearer)
			.unwrap_or_default()
	} else {
		from_api_key.to_string()
	};
	if raw.is_empty() || raw.len() > API_KEY_MAX_LENGTH {
		return None;
	}
	Some(raw)
}

/// Cheap shape gate before any crypto or I/O.
pub fn is_plausible_api_key_shape(key: &str) -> bool {
	(API_KEY_MIN_LENGTH..=API_KEY_MAX_LENGTH).contains(&key.len())
		&& key.contains('_')
		&& key
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn extracts_session_token_variants() {
		assert_eq!(
			extract_session_token(Some("a=1; reloop.session_token=tok.sig")),
			Some("tok".into())
		);
		assert_eq!(
			extract_session_token(Some("__Secure-reloop.session_token=tok%2Ex.sig")),
			Some("tok".into())
		);
		assert_eq!(extract_session_token(Some("other=1")), None);
		assert_eq!(extract_session_token(None), None);
	}

	#[test]
	fn extracts_api_key_from_either_header() {
		let mut headers = HeaderMap::new();
		headers.insert("authorization", "bearer rl_prod_abc".parse().unwrap());
		assert_eq!(extract_api_key(&headers), Some("rl_prod_abc".into()));
		headers.insert("x-api-key", " rl_prod_xyz ".parse().unwrap());
		assert_eq!(extract_api_key(&headers), Some("rl_prod_xyz".into()));
		headers.insert("x-api-key", "x".repeat(129).parse().unwrap());
		assert_eq!(extract_api_key(&headers), None);
	}

	#[test]
	fn api_key_shape_gate() {
		assert!(is_plausible_api_key_shape("rl_prod_abcdefghijklmnopqrst"));
		assert!(!is_plausible_api_key_shape("rl_prod_short"));
		assert!(!is_plausible_api_key_shape("rl_prod_abcdefghijklmnop.rst"));
	}
}
