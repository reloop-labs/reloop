//! Baseline per-client rate limit, a port of `apiRateLimitPlugin`. Buckets
//! live in Redis under `rl:api:*` and are shared with the Bun services. Fails
//! open when Redis is slow or down.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{
	extract::{ConnectInfo, Request, State},
	http::{HeaderMap, HeaderName, HeaderValue},
	middleware::Next,
	response::{IntoResponse, Response},
};

use super::normalized_path;
use crate::{
	auth::{
		keys::{
			INTERNAL_SECRET_HEADER, extract_api_key, extract_session_token, header, sha256_hex,
		},
		timing_safe_eq,
	},
	cache::Redis,
	config::{env_opt, env_parse, sanitize_internal_secret},
	error::ApiError,
};

const KEY_PREFIX: &str = "rl:api";
const REDIS_DEADLINE: Duration = Duration::from_millis(250);
const EXCLUDED_SUFFIXES: &[&str] = &["/health", "/healthz"];

pub struct RateLimit {
	redis: Redis,
	max: i64,
	window_seconds: i64,
	internal_secret: Option<String>,
}

impl RateLimit {
	/// Limits from `API_RATE_LIMIT_MAX` (600) per `API_RATE_LIMIT_WINDOW_SECONDS`
	/// (60), skipping callers that present `RELOOP_INTERNAL_SECRET`.
	pub fn from_env(redis: Redis) -> Arc<Self> {
		let positive = |name, fallback| {
			Some(env_parse::<i64>(name, fallback))
				.filter(|v| *v > 0)
				.unwrap_or(fallback)
		};
		Arc::new(Self {
			redis,
			max: positive("API_RATE_LIMIT_MAX", 600),
			window_seconds: positive("API_RATE_LIMIT_WINDOW_SECONDS", 60),
			internal_secret: sanitize_internal_secret(env_opt("RELOOP_INTERNAL_SECRET")),
		})
	}

	async fn consume(&self, key: &str) -> anyhow::Result<(i64, i64)> {
		let count = self.redis.incr(key).await?;
		if count == 1 {
			self.redis.expire(key, self.window_seconds).await?;
		}
		// A key without an expiry would count forever; re-arm the window.
		let mut ttl = self.redis.ttl(key).await?;
		if ttl < 0 {
			self.redis.expire(key, self.window_seconds).await?;
			ttl = self.window_seconds;
		}
		Ok((count, ttl))
	}
}

fn hash32(value: &str) -> String {
	sha256_hex(value)[..32].to_string()
}

/// One bucket per credential, so customers behind a shared IP are metered
/// fairly; anonymous traffic falls back to the client IP.
fn client_key(headers: &HeaderMap, peer_ip: Option<String>) -> String {
	if let Some(api_key) = extract_api_key(headers) {
		return format!("key:{}", hash32(&api_key));
	}
	if let Some(session) = extract_session_token(header(headers, "cookie")) {
		return format!("session:{}", hash32(&session));
	}
	let first = |name: &str| {
		header(headers, name)
			.and_then(|v| v.split(',').next())
			.map(str::trim)
			.filter(|v| !v.is_empty())
			.map(str::to_string)
	};
	let ip = first("cf-connecting-ip")
		.or_else(|| first("x-forwarded-for"))
		.or_else(|| first("x-real-ip"))
		.or(peer_ip)
		.unwrap_or_else(|| "unknown".to_string());
	format!("ip:{ip}")
}

pub fn rate_limit_headers(
	limit: i64,
	remaining: i64,
	reset_seconds: i64,
	retry_after: Option<i64>,
) -> Vec<(&'static str, String)> {
	let (limit, remaining, reset) = (limit.max(0), remaining.max(0), reset_seconds.max(0));
	let mut headers = vec![
		("ratelimit-limit", limit.to_string()),
		("ratelimit-remaining", remaining.to_string()),
		("ratelimit-reset", reset.to_string()),
		("x-ratelimit-limit", limit.to_string()),
		("x-ratelimit-remaining", remaining.to_string()),
		("x-ratelimit-reset", reset.to_string()),
	];
	if let Some(retry) = retry_after.filter(|r| *r > 0) {
		headers.push(("retry-after", retry.max(1).to_string()));
	}
	headers
}

pub async fn rate_limit(
	State(limiter): State<Arc<RateLimit>>,
	request: Request,
	next: Next,
) -> Response {
	let path = normalized_path(request.uri().path());
	if EXCLUDED_SUFFIXES
		.iter()
		.any(|suffix| path.ends_with(suffix))
	{
		return next.run(request).await;
	}
	let headers = request.headers();
	if let (Some(provided), Some(secret)) = (
		header(headers, INTERNAL_SECRET_HEADER),
		limiter.internal_secret.as_deref(),
	) && timing_safe_eq(provided, secret)
	{
		return next.run(request).await;
	}

	let peer_ip = request
		.extensions()
		.get::<ConnectInfo<SocketAddr>>()
		.map(|info| info.0.ip().to_string());
	let key = format!("{KEY_PREFIX}:{}", client_key(headers, peer_ip));
	let (count, ttl) = match tokio::time::timeout(REDIS_DEADLINE, limiter.consume(&key)).await {
		Ok(Ok(result)) => result,
		Ok(Err(error)) => {
			tracing::error!(error = %error, "API rate limiter Redis error — failing open");
			return next.run(request).await;
		}
		Err(_) => {
			tracing::error!("API rate limiter Redis timed out — failing open");
			return next.run(request).await;
		}
	};

	let limited = count > limiter.max;
	let reset_seconds = ttl.max(1);
	let rate_headers = rate_limit_headers(
		limiter.max,
		limiter.max - count,
		reset_seconds,
		limited.then_some(reset_seconds),
	);

	let mut response = if limited {
		ApiError::new(429, "Too many requests")
			.why(format!("This client exceeded {} API requests per {}s.", limiter.max, limiter.window_seconds))
			.fix(format!(
				"Wait {reset_seconds} second(s) before retrying, and pace requests using the ratelimit-remaining and ratelimit-reset headers."
			))
			.link("https://reloop.sh/docs/api/usage-limits")
			.into_response()
	} else {
		next.run(request).await
	};
	let response_headers = response.headers_mut();
	for (name, value) in rate_headers {
		// Routes with stricter limiters set their own values.
		let name = HeaderName::from_static(name);
		if !response_headers.contains_key(&name)
			&& let Ok(value) = HeaderValue::from_str(&value)
		{
			response_headers.insert(name, value);
		}
	}
	response
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn buckets_by_credential_then_ip() {
		let mut headers = HeaderMap::new();
		assert_eq!(client_key(&headers, None), "ip:unknown");
		assert_eq!(client_key(&headers, Some("10.0.0.1".into())), "ip:10.0.0.1");
		headers.insert("x-forwarded-for", "1.2.3.4, 5.6.7.8".parse().unwrap());
		assert_eq!(client_key(&headers, Some("10.0.0.1".into())), "ip:1.2.3.4");
		headers.insert("cookie", "reloop.session_token=tok.sig".parse().unwrap());
		assert_eq!(
			client_key(&headers, None),
			format!("session:{}", hash32("tok"))
		);
		headers.insert("x-api-key", "rl_prod_abc".parse().unwrap());
		assert_eq!(
			client_key(&headers, None),
			format!("key:{}", hash32("rl_prod_abc"))
		);
	}

	#[test]
	fn headers_clamp_and_retry_after() {
		let headers = rate_limit_headers(600, -3, 17, Some(17));
		assert!(headers.contains(&("ratelimit-remaining", "0".into())));
		assert!(headers.contains(&("retry-after", "17".into())));
		assert_eq!(rate_limit_headers(600, 5, 17, None).len(), 6);
	}
}
