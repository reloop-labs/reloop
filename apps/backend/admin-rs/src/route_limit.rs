//! Per-route limits on top of the global rate limiter, through
//! `reloop_service::middleware::route_limit` (fixed window in Redis, fails
//! open). The support send limit and the public startup form use it.

use axum::{
	extract::FromRequestParts,
	http::{HeaderName, HeaderValue, request::Parts},
	response::{IntoResponse, Response},
};
use reloop_service::{
	cache::Redis,
	middleware::{
		client_ip::client_ip_from_parts,
		route_limit::{RouteLimit, RouteLimitOutcome, check_route_limit},
	},
};

/// The client IP under the shared proxy policy, `None` when unknown.
pub struct ClientIp(pub Option<String>);

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
	type Rejection = std::convert::Infallible;

	async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
		Ok(Self(client_ip_from_parts(parts).map(|ip| ip.to_string())))
	}
}

/// The 429 for `outcome`, with its `ratelimit-*` and `retry-after` headers.
pub fn limited_response(limit: &RouteLimit, outcome: &RouteLimitOutcome) -> Response {
	let mut response = outcome.error(limit).into_response();
	for (name, value) in outcome.headers(limit) {
		if let Ok(value) = HeaderValue::from_str(&value) {
			response
				.headers_mut()
				.insert(HeaderName::from_static(name), value);
		}
	}
	response
}

/// Counts one request on `key` (a raw Redis key): `Err` with the 429 when
/// over `limit`.
pub async fn enforce(redis: &Redis, key: &str, limit: &RouteLimit) -> Result<(), Response> {
	let outcome = check_route_limit(redis, key, limit).await;
	if outcome.limited {
		return Err(limited_response(limit, &outcome));
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	const LIMIT: RouteLimit = RouteLimit {
		namespace: "test",
		max: 1,
		window_seconds: 60,
	};

	#[test]
	fn limited_responses_carry_status_and_headers() {
		let outcome = RouteLimitOutcome {
			limited: true,
			remaining: 0,
			retry_after: 42,
		};
		let response = limited_response(&LIMIT, &outcome);
		assert_eq!(response.status(), 429);
		assert_eq!(response.headers()["retry-after"], "42");
		assert_eq!(response.headers()["ratelimit-limit"], "1");
	}

	#[tokio::test]
	async fn enforces_in_local_redis() {
		let redis = Redis::open("redis://:reloop123@localhost:6379").unwrap();
		if redis.ping().await.is_err() {
			eprintln!("skipping: Redis not reachable");
			return;
		}
		let key = format!("admin:test:route-limit:{}", cuid2::create_id());
		assert!(enforce(&redis, &key, &LIMIT).await.is_ok());
		let limited = enforce(&redis, &key, &LIMIT).await.unwrap_err();
		// The key expires with its window.
		assert_eq!(limited.status(), 429);
	}

	#[tokio::test]
	async fn fails_open_without_redis() {
		let redis = Redis::open("redis://127.0.0.1:1").unwrap();
		assert!(enforce(&redis, "admin:test:x", &LIMIT).await.is_ok());
	}
}
