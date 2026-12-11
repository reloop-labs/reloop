//! The route table, the middleware stack and the OpenAPI document.
//!
//! Every TS route is registered here with its final handler name, per-IP
//! tier and body cap. Phase-1 ports change only their own module under
//! `routes/tools/`; this file should not need edits (add a path to `ApiDoc`
//! only if a tool gains a new public endpoint).

use std::sync::Arc;

use axum::{
	Router,
	extract::{DefaultBodyLimit, Request},
	http::Method,
	middleware::{from_fn, from_fn_with_state},
	response::IntoResponse,
	routing::{MethodRouter, get, post},
};
use reloop_service::{
	ApiError,
	middleware::{
		rate_limit::{RateLimit, rate_limit},
		secure_headers::secure_headers,
	},
};
use utoipa::OpenApi;

use crate::{
	config::limits::{BATCH_BODY_BYTES, MAX_REQUEST_BODY_BYTES, SMALL_BODY_BYTES, SPAM_BODY_BYTES},
	limits, middleware,
	routes::{self, tools::*},
	state::AppState,
};

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/tools";

#[derive(OpenApi)]
#[openapi(
	info(
		title = "Tools Service",
		description = "Disposable, role and free-provider checks for email addresses, deliverability and DNS tools. Public and unauthenticated — no API key required, rate limited per IP."
	),
	paths(
		temp_email_checker::post,
		email_health_check::post,
		email_health_check::batch_create,
		email_health_check::batch_poll,
		spam_check::post,
		spam_check::rewrite,
		blocklist_check::post,
		dns_lookup::post,
		auth_checker::post,
		spoof_checker::post,
		who_sends::post,
		domain_age::post,
		lookalike_watch::post,
		bimi_check::post,
		domain_reputation::post,
		deliverability_test::create,
		deliverability_test::poll,
		deliverability_test::inject,
	),
	tags((name = "Tools"))
)]
struct ApiDoc;

/// The OpenAPI document, with paths under [`PREFIX`].
pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
	spec.info.version = routes::landing::VERSION.to_string();
	spec.paths.paths = std::mem::take(&mut spec.paths.paths)
		.into_iter()
		.map(|(path, item)| (format!("{PREFIX}{path}"), item))
		.collect();
	spec
}

/// Which per-IP tier guards a route (`middleware/rate-limit.ts` macros).
#[derive(Clone, Copy)]
enum Tier {
	Standard,
	Heavy,
	Poll,
	/// The handler applies its own limit (hourly session/batch limits) or
	/// the route is guarded by [`middleware::inject_guard`].
	Own,
}

/// `methods` with its per-IP tier and body cap. Route layers run before
/// extractors, so an over-budget or oversized request is refused before its
/// body is read or parsed.
fn guarded(
	state: &AppState,
	tier: Tier,
	body_limit: usize,
	methods: MethodRouter<AppState>,
) -> MethodRouter<AppState> {
	let methods = methods.layer(DefaultBodyLimit::max(body_limit));
	match tier {
		Tier::Standard => methods.route_layer(from_fn_with_state(state.clone(), limits::standard)),
		Tier::Heavy => methods.route_layer(from_fn_with_state(state.clone(), limits::heavy)),
		Tier::Poll => methods.route_layer(from_fn_with_state(state.clone(), limits::poll)),
		Tier::Own => methods,
	}
}

/// All routes, relative to [`PREFIX`].
pub fn router(state: &AppState) -> Router<AppState> {
	use Tier::*;
	use routes::landing;

	let small = SMALL_BODY_BYTES;
	let g = |tier, limit, methods| guarded(state, tier, limit, methods);

	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		// (a) address checks
		.route(
			"/v1/temp-email-checker",
			g(
				Standard,
				small,
				post(temp_email_checker::post).get(temp_email_checker::get),
			),
		)
		.route(
			"/v1/check",
			g(
				Standard,
				small,
				post(temp_email_checker::check_post).get(temp_email_checker::check_get),
			),
		)
		.route(
			"/v1/email-health-check",
			g(
				Standard,
				small,
				post(email_health_check::post).get(email_health_check::get),
			),
		)
		.route(
			"/v1/email-health-check/batch",
			g(
				Own,
				BATCH_BODY_BYTES,
				post(email_health_check::batch_create),
			),
		)
		.route(
			"/v1/email-health-check/batch/{token}",
			g(Poll, small, get(email_health_check::batch_poll)),
		)
		// (b) content
		.route(
			"/v1/spam-check",
			g(
				Standard,
				SPAM_BODY_BYTES,
				post(spam_check::post).get(spam_check::get),
			),
		)
		.route(
			"/v1/spam-check/rewrite",
			g(Standard, SPAM_BODY_BYTES, post(spam_check::rewrite)),
		)
		// (c) blocklists
		.route(
			"/v1/blocklist-check",
			g(
				Heavy,
				small,
				post(blocklist_check::post).get(blocklist_check::get),
			),
		)
		// (d) DNS and authentication
		.route(
			"/v1/dns-lookup",
			g(Standard, small, post(dns_lookup::post).get(dns_lookup::get)),
		)
		.route(
			"/v1/auth-checker",
			g(
				Standard,
				small,
				post(auth_checker::post).get(auth_checker::get),
			),
		)
		.route(
			"/v1/spoof-checker",
			g(
				Standard,
				small,
				post(spoof_checker::post).get(spoof_checker::get),
			),
		)
		.route(
			"/v1/who-sends",
			g(Standard, small, post(who_sends::post).get(who_sends::get)),
		)
		// (e) BIMI, age, reputation
		.route(
			"/v1/bimi-check",
			g(Standard, small, post(bimi_check::post).get(bimi_check::get)),
		)
		.route(
			"/v1/domain-age",
			g(Standard, small, post(domain_age::post).get(domain_age::get)),
		)
		.route(
			"/v1/domain-reputation",
			g(
				Heavy,
				small,
				post(domain_reputation::post).get(domain_reputation::get),
			),
		)
		// (f) lookalikes
		.route(
			"/v1/lookalike-watch",
			g(
				Heavy,
				small,
				post(lookalike_watch::post).get(lookalike_watch::get),
			),
		)
		// Phase 2: inbox tester
		.route(
			"/v1/deliverability-test",
			g(Own, small, post(deliverability_test::create)),
		)
		.route(
			"/v1/deliverability-test/{token}",
			g(Poll, small, get(deliverability_test::poll)),
		)
		.route(
			"/v1/deliverability-test/inject",
			post(deliverability_test::inject)
				.layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
				.route_layer(from_fn_with_state(state.clone(), middleware::inject_guard)),
		)
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}

async fn not_found(method: Method, request: Request) -> impl IntoResponse {
	ApiError::route_not_found(method.as_str(), request.uri().path())
}

/// The full app: `reloop_service::server::build`'s stack, with the tools'
/// User-Agent exemptions, open CORS and token-redacting request log.
/// Outermost first: secure headers, CORS (preflights end here; every
/// response, 429s included, gets the header), global rate limit, request
/// log, then the routes (UA rule, per-route tier and body cap).
pub fn build(state: AppState, limiter: Arc<RateLimit>) -> Router {
	let routes = router(&state).route_layer(from_fn(middleware::require_user_agent));
	Router::new()
		.nest(PREFIX, routes)
		.fallback(not_found)
		.method_not_allowed_fallback(not_found)
		.layer(DefaultBodyLimit::max(SMALL_BODY_BYTES))
		.layer(from_fn(middleware::request_log))
		.layer(from_fn_with_state(limiter, rate_limit))
		.layer(from_fn(middleware::cors))
		.layer(from_fn(secure_headers))
		.with_state(state)
}

#[cfg(test)]
mod tests;
