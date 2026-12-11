//! Per-IP limits for the anonymous tools (`middleware/rate-limit.ts`), on top
//! of the platform-wide limiter every service runs (600/min per client).
//!
//! Every public route is wired to a tier in `app.rs`, as a route layer, so a
//! request over budget is refused before its body is read. Keys are raw and
//! unprefixed, shared with the TS service during cutover:
//! `rate-limit:<bucket>:<ip>`. Counting goes through
//! [`reloop_service::middleware::route_limit`], which re-arms a counter that
//! lost its TTL (no permanent lockout) and fails open after 250 ms.

use std::net::{IpAddr, SocketAddr};

use axum::{
	extract::{ConnectInfo, Request, State},
	http::{HeaderName, HeaderValue},
	middleware::Next,
	response::{IntoResponse, Response},
};
use reloop_service::{
	ApiError,
	cache::Redis,
	middleware::{
		client_ip::client_ip,
		route_limit::{RouteLimit, RouteLimitOutcome, check_route_limit},
	},
};

use crate::{
	config::limits::{
		HEAVY_RATE_LIMIT_MAX, INJECT_RATE_LIMIT_MAX, MAX_BATCH_JOBS_PER_IP_PER_HOUR,
		MAX_SESSIONS_PER_IP_PER_HOUR, POLL_RATE_LIMIT_MAX, RATE_LIMIT_MAX,
		RATE_LIMIT_WINDOW_SECONDS,
	},
	errors,
	state::AppState,
};

/// A per-IP budget. `namespace` is the bucket in the Redis key.
pub type Tier = RouteLimit;

/// Single cheap lookups. Bucket name kept from v1.
pub const STANDARD: Tier = RouteLimit {
	namespace: "check",
	max: RATE_LIMIT_MAX,
	window_seconds: RATE_LIMIT_WINDOW_SECONDS,
};

/// Tools that fan out to hundreds of DNS/DNSBL queries per request.
pub const HEAVY: Tier = RouteLimit {
	namespace: "heavy",
	max: HEAVY_RATE_LIMIT_MAX,
	window_seconds: RATE_LIMIT_WINDOW_SECONDS,
};

/// Status polls: Redis reads only, but still anonymous.
pub const POLL: Tier = RouteLimit {
	namespace: "poll",
	max: POLL_RATE_LIMIT_MAX,
	window_seconds: RATE_LIMIT_WINDOW_SECONDS,
};

/// Anonymous raw-MIME ingestion. Internal callers are exempt.
pub const INJECT: Tier = RouteLimit {
	namespace: "inject",
	max: INJECT_RATE_LIMIT_MAX,
	window_seconds: RATE_LIMIT_WINDOW_SECONDS,
};

/// Deliverability test sessions created per IP per hour. Checked in the
/// handler (it has its own 429 wording).
pub const DELIVERABILITY_SESSION: Tier = RouteLimit {
	namespace: "deliverability-session",
	max: MAX_SESSIONS_PER_IP_PER_HOUR,
	window_seconds: 3600,
};

/// Batch health checks per IP per hour. Checked in the handler.
pub const EMAIL_HEALTH_BATCH: Tier = RouteLimit {
	namespace: "email-health-batch",
	max: MAX_BATCH_JOBS_PER_IP_PER_HOUR,
	window_seconds: 3600,
};

/// The caller's IP under the shared policy, or `None` when unknown.
pub fn request_ip(request: &Request) -> Option<IpAddr> {
	let peer = request
		.extensions()
		.get::<ConnectInfo<SocketAddr>>()
		.map(|info| info.0.ip());
	client_ip(request.headers(), peer)
}

/// The Redis key for `tier` and `ip` (`"unknown"` without one, as in TS).
pub fn key(tier: &Tier, ip: Option<IpAddr>) -> String {
	match ip {
		Some(ip) => format!("rate-limit:{}:{ip}", tier.namespace),
		None => format!("rate-limit:{}:unknown", tier.namespace),
	}
}

/// Counts one hit for `ip` in `tier`.
pub async fn consume(redis: &Redis, tier: &Tier, ip: Option<IpAddr>) -> RouteLimitOutcome {
	check_route_limit(redis, &key(tier, ip), tier).await
}

/// Writes `ratelimit-*` (and `retry-after` when limited) onto `response`,
/// replacing the global limiter's, as the TS macro did.
pub fn apply_headers(response: &mut Response, tier: &Tier, outcome: &RouteLimitOutcome) {
	for (name, value) in outcome.headers(tier) {
		if let Ok(value) = HeaderValue::from_str(&value) {
			response
				.headers_mut()
				.insert(HeaderName::from_static(name), value);
		}
	}
}

/// The 429 for `tier` (`limit()` in `middleware/rate-limit.ts`).
pub fn limited_error(tier: &Tier, outcome: &RouteLimitOutcome, unit: &str) -> ApiError {
	errors::too_many_requests(tier.max, tier.window_seconds, outcome.retry_after, unit)
}

async fn enforce(state: &AppState, tier: &Tier, request: Request, next: Next) -> Response {
	let outcome = consume(&state.redis, tier, request_ip(&request)).await;
	let mut response = if outcome.limited {
		limited_error(tier, &outcome, "checks").into_response()
	} else {
		next.run(request).await
	};
	apply_headers(&mut response, tier, &outcome);
	response
}

/// Route layer: [`STANDARD`].
pub async fn standard(State(state): State<AppState>, request: Request, next: Next) -> Response {
	enforce(&state, &STANDARD, request, next).await
}

/// Route layer: [`HEAVY`].
pub async fn heavy(State(state): State<AppState>, request: Request, next: Next) -> Response {
	enforce(&state, &HEAVY, request, next).await
}

/// Route layer: [`POLL`].
pub async fn poll(State(state): State<AppState>, request: Request, next: Next) -> Response {
	enforce(&state, &POLL, request, next).await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn keys_match_the_ts_service() {
		let ip: IpAddr = "203.0.113.7".parse().unwrap();
		assert_eq!(key(&STANDARD, Some(ip)), "rate-limit:check:203.0.113.7");
		assert_eq!(key(&HEAVY, None), "rate-limit:heavy:unknown");
		assert_eq!(
			key(&EMAIL_HEALTH_BATCH, Some(ip)),
			"rate-limit:email-health-batch:203.0.113.7"
		);
		assert_eq!(
			key(&DELIVERABILITY_SESSION, Some(ip)),
			"rate-limit:deliverability-session:203.0.113.7"
		);
	}

	#[test]
	fn limited_body_matches_the_ts_wording() {
		let outcome = RouteLimitOutcome {
			limited: true,
			remaining: 0,
			retry_after: 12,
		};
		let body = serde_json::to_value(&*limited_error(&HEAVY, &outcome, "checks").body).unwrap();
		assert_eq!(body["message"], "Too many requests");
		assert_eq!(
			body["why"],
			"This endpoint allows 10 checks per 60s from one IP address."
		);
		assert_eq!(body["fix"], "Wait 12 second(s) before retrying.");
	}
}
