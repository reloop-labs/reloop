//! Per-organization management limits, a port of
//! `src/middleware/rate-limit.ts` (`rateLimitPlugin` / `rateLimit: true`).
//!
//! Key `rate-limit:mgmt:<namespace>:<organizationId>` (raw, unprefixed, as
//! the TS `RedisCache.increment` used it), fixed window, fails open. The
//! `ratelimit-*` headers are set on every response of the route, the 429
//! body carries `retryAfter`. Routes without an organization (the Domain
//! Connect callback) are never limited, exactly as in the TS.
//!
//! ```ignore
//! pub async fn send_test_email(State(state): State<AppState>, Auth(ctx): Auth, ...) -> Response {
//!     route_limit::limited(&state, &ctx, &route_limit::SMTP_TEST_SEND, async {
//!         /* handler body returning Response */
//!     })
//!     .await
//! }
//! ```
//!
//! Routes that are rate limited *and* audited (create, update, delete,
//! verify, forward-dns) use `audit::respond_limited`, which also audits the
//! 429 (`domain.<action>_rate_limited`) as the TS hook did.

use axum::{
	Json,
	http::{HeaderName, HeaderValue, StatusCode},
	response::{IntoResponse, Response},
};
use reloop_service::{
	auth::AuthContext,
	middleware::route_limit::{RouteLimit, RouteLimitOutcome, check_route_limit},
};
use serde_json::{Value, json};

use crate::state::AppState;

const fn limit(namespace: &'static str, max: i64) -> RouteLimit {
	RouteLimit {
		namespace,
		max,
		window_seconds: 60,
	}
}

/// `POST /v1/create`.
pub const CREATE: RouteLimit = limit("create", 10);
/// `DELETE /v1/{domain_id}`.
pub const DELETE: RouteLimit = limit("delete", 10);
/// `PATCH /v1/{domain_id}`.
pub const UPDATE: RouteLimit = limit("update", 10);
/// `POST /v1/verify/{domain_id}` and `/forward-dns` (one shared bucket).
pub const VERIFY: RouteLimit = limit("verify", 10);
/// `POST /v1/smtp-providers`.
pub const SMTP_CREATE: RouteLimit = limit("smtp-create", 10);
/// `POST /v1/smtp-providers/test-send`.
pub const SMTP_TEST_SEND: RouteLimit = limit("smtp-test-send", 5);
/// `POST /v1/smtp-providers/{provider_id}/test`.
pub const SMTP_TEST: RouteLimit = limit("smtp-test", 5);
/// `PATCH /v1/smtp-providers/{provider_id}`.
pub const SMTP_UPDATE: RouteLimit = limit("smtp-update", 20);
/// `GET /v1/domain-connect/apply-url/{domain_id}`.
pub const DC_APPLY: RouteLimit = limit("dc-apply", 10);
/// `GET /v1/domain-connect/discover/{domain_id}`.
pub const DC_DISCOVER: RouteLimit = limit("dc-discover", 10);

/// `rate-limit:mgmt:<namespace>:<organizationId>`.
pub fn key(limit: &RouteLimit, organization_id: &str) -> String {
	format!("rate-limit:mgmt:{}:{organization_id}", limit.namespace)
}

/// Counts this request against `limit`; `None` without an organization
/// (never limited). Use [`limited`] or `audit::respond_limited` unless a
/// handler needs the outcome itself.
pub async fn check(
	state: &AppState,
	ctx: &AuthContext,
	limit: &RouteLimit,
) -> Option<RouteLimitOutcome> {
	let organization_id = ctx.organization_id.as_deref()?;
	Some(check_route_limit(&state.redis, &key(limit, organization_id), limit).await)
}

/// Puts the limit's `ratelimit-*` (and, when limited, `retry-after`)
/// headers on `response`, replacing the global limiter's.
pub fn set_headers(response: &mut Response, limit: &RouteLimit, outcome: &RouteLimitOutcome) {
	let headers = response.headers_mut();
	for (name, value) in outcome.headers(limit) {
		if let Ok(value) = HeaderValue::from_str(&value) {
			headers.insert(HeaderName::from_static(name), value);
		}
	}
}

/// The 429 body. The TS macro answered it with `status(429, {..})` from its
/// `resolve`, an early response `apiErrorsPlugin` never saw: no `code` or
/// `link`, and `retryAfter` last.
pub fn too_many_requests_body(limit: &RouteLimit, outcome: &RouteLimitOutcome) -> Value {
	json!({
		"message": "Too many requests",
		"why": format!(
			"You have exceeded the limit of {} requests per {}s window for this operation.",
			limit.max, limit.window_seconds
		),
		"fix": format!("Wait {} second(s) before retrying.", outcome.retry_after),
		"retryAfter": outcome.retry_after,
	})
}

/// The 429 response (headers are set by [`set_headers`]).
pub fn too_many_requests(limit: &RouteLimit, outcome: &RouteLimitOutcome) -> Response {
	(
		StatusCode::TOO_MANY_REQUESTS,
		Json(too_many_requests_body(limit, outcome)),
	)
		.into_response()
}

/// Runs `handler` unless the organization is over `limit`, and puts the
/// limit's headers on whatever it answers. For a route that is also
/// audited, use `audit::respond_limited` so the 429 is audited too.
pub async fn limited(
	state: &AppState,
	ctx: &AuthContext,
	limit: &RouteLimit,
	handler: impl Future<Output = Response>,
) -> Response {
	let Some(outcome) = check(state, ctx, limit).await else {
		return handler.await;
	};
	let mut response = if outcome.limited {
		too_many_requests(limit, &outcome)
	} else {
		handler.await
	};
	set_headers(&mut response, limit, &outcome);
	response
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn keys_match_the_typescript_service() {
		assert_eq!(key(&CREATE, "org_1"), "rate-limit:mgmt:create:org_1");
		assert_eq!(
			key(&SMTP_TEST_SEND, "org_1"),
			"rate-limit:mgmt:smtp-test-send:org_1"
		);
		assert_eq!((SMTP_UPDATE.max, SMTP_UPDATE.window_seconds), (20, 60));
	}

	#[test]
	fn the_429_body_is_the_macros_own() {
		let outcome = RouteLimitOutcome {
			limited: true,
			remaining: 0,
			retry_after: 42,
		};
		let body = too_many_requests_body(&CREATE, &outcome);
		let keys: Vec<_> = body.as_object().unwrap().keys().cloned().collect();
		assert_eq!(keys, ["message", "why", "fix", "retryAfter"]);
		assert_eq!(
			body["why"],
			"You have exceeded the limit of 10 requests per 60s window for this operation."
		);
		assert_eq!(body["fix"], "Wait 42 second(s) before retrying.");
		assert_eq!(body["retryAfter"], 42);
	}
}
