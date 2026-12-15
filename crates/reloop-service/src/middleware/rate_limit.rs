//! Baseline rate limit for every API request, a port of `apiRateLimitPlugin`
//! (`@reloop/auth/middleware/api-rate-limit.ts`). Buckets live in Redis under
//! `rl:api:*` and are shared with the Bun services, so keys, limits and
//! responses must match the TypeScript side. Fails open when Redis is slow or
//! down: losing a limit beats rejecting every request.
//!
//! # Buckets
//!
//! Every request counts against two fixed-window buckets and is rejected
//! when either is over its ceiling:
//!
//! - **Client** (`API_RATE_LIMIT_MAX`, 600): `rl:api:key:<hash>` for an API
//!   key, `rl:api:session:<hash>` for a session cookie, else
//!   `rl:api:ip:<ip>`. One bucket per credential, so customers behind a
//!   shared IP are metered separately.
//! - **IP total** (`API_RATE_LIMIT_IP_MAX`, 3000): `rl:api:ipall:<ip>`,
//!   counting all requests from the client IP whatever they carry.
//!
//! The client bucket is keyed on the credential *before* it is validated, so
//! inventing a new API key per request would otherwise get a fresh 600/min
//! bucket each time. The IP-total bucket caps that at 3000/min per IP, which
//! is high enough for many real users behind one NAT. It is a separate key
//! rather than `rl:api:ip:<ip>` so that credentialed traffic from a busy NAT
//! does not use up the 600/min budget of anonymous requests from it.
//!
//! The `ratelimit-*` headers describe whichever bucket is stricter: the one
//! that is limited, else the one with fewer requests remaining.
//!
//! # Failed authentication
//!
//! After `API_AUTH_FAIL_MAX` (30) responses with status 401 to one client IP
//! within `API_AUTH_FAIL_WINDOW_SECONDS` (60), the IP's requests get 429
//! before any credential lookup until the window ends
//! (`rl:api:authfail:ip:<ip>`).
//!
//! # Exempt
//!
//! `GET /api/<service>/health`, `GET /api/<service>/healthz` and
//! `GET /healthz`, exactly, and callers presenting `RELOOP_INTERNAL_SECRET`.
//!
//! The client IP comes from [`super::client_ip`].

use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{
	extract::{ConnectInfo, Request, State},
	http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
	middleware::Next,
	response::{IntoResponse, Response},
};
use futures_util::future::join_all;

use super::{client_ip::ClientIpPolicy, normalized_path};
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
const IP_TOTAL_PREFIX: &str = "rl:api:ipall";
const AUTH_FAIL_PREFIX: &str = "rl:api:authfail:ip";
const REDIS_DEADLINE: Duration = Duration::from_millis(250);
const USAGE_LIMITS_DOCS: &str = "https://reloop.sh/docs/api/usage-limits";

pub struct RateLimit {
	redis: Redis,
	max: i64,
	ip_max: i64,
	window_seconds: i64,
	auth_fail_max: i64,
	auth_fail_window_seconds: i64,
	internal_secret: Option<String>,
	client_ip: ClientIpPolicy,
	/// Exact paths that only get the per-credential bucket.
	per_ip_exempt_paths: Vec<String>,
}

impl RateLimit {
	/// Limits from `API_RATE_LIMIT_MAX` (600) per credential and
	/// `API_RATE_LIMIT_IP_MAX` (3000) per IP, per
	/// `API_RATE_LIMIT_WINDOW_SECONDS` (60); `API_AUTH_FAIL_MAX` (30) failed
	/// authentications per IP per `API_AUTH_FAIL_WINDOW_SECONDS` (60); the
	/// client IP per `TRUSTED_PROXY_HOPS` and `TRUST_CLOUDFLARE_HEADERS`.
	/// Callers that present `RELOOP_INTERNAL_SECRET` skip all of it.
	pub fn from_env(redis: Redis) -> Arc<Self> {
		let positive = |name, fallback| {
			Some(env_parse::<i64>(name, fallback))
				.filter(|v| *v > 0)
				.unwrap_or(fallback)
		};
		Arc::new(Self {
			redis,
			max: positive("API_RATE_LIMIT_MAX", 600),
			ip_max: positive("API_RATE_LIMIT_IP_MAX", 3000),
			window_seconds: positive("API_RATE_LIMIT_WINDOW_SECONDS", 60),
			auth_fail_max: positive("API_AUTH_FAIL_MAX", 30),
			auth_fail_window_seconds: positive("API_AUTH_FAIL_WINDOW_SECONDS", 60),
			internal_secret: sanitize_internal_secret(env_opt("RELOOP_INTERNAL_SECRET")),
			client_ip: *ClientIpPolicy::global(),
			per_ip_exempt_paths: Vec::new(),
		})
	}

	/// [`Self::from_env`] plus `perIpExemptPaths`: exact request paths
	/// (`/api/domain/v1/smtp-auth`) whose traffic one trusted machine relays
	/// for many customers (KumoMTA's SMTP AUTH, Dovecot's IMAP login), so
	/// every request arrives from the same IP. Per-IP limits (the
	/// failed-auth throttle and the IP ceiling) would let one customer's
	/// wrong passwords lock out everyone, so these paths only get the
	/// per-credential bucket.
	pub fn from_env_with_per_ip_exempt_paths(redis: Redis, paths: &[&str]) -> Arc<Self> {
		let mut limiter =
			Arc::into_inner(Self::from_env(redis)).expect("a fresh Arc has one owner");
		limiter.per_ip_exempt_paths = paths.iter().map(|p| p.to_string()).collect();
		Arc::new(limiter)
	}

	fn is_per_ip_exempt(&self, path: &str) -> bool {
		self.per_ip_exempt_paths.iter().any(|p| p == path)
	}

	/// The buckets this request counts against: the client bucket, and the
	/// IP total unless the path is per-IP exempt (`relayed`).
	fn buckets(&self, headers: &HeaderMap, ip: &str, relayed: bool) -> Vec<Bucket> {
		let mut buckets = vec![Bucket {
			key: format!("{KEY_PREFIX}:{}", client_key(headers, ip)),
			max: self.max,
			scope: Scope::Client,
		}];
		if !relayed {
			buckets.push(Bucket {
				key: format!("{IP_TOTAL_PREFIX}:{ip}"),
				max: self.ip_max,
				scope: Scope::Ip,
			});
		}
		buckets
	}

	/// Counts the request in every bucket at once. Buckets Redis could not
	/// count in time are left out (fail open).
	async fn hit_all(&self, buckets: &[Bucket]) -> Vec<Hit> {
		let counted = join_all(buckets.iter().map(|bucket| async move {
			let result = tokio::time::timeout(
				REDIS_DEADLINE,
				consume(&self.redis, &bucket.key, self.window_seconds),
			)
			.await;
			match result {
				Ok(Ok((count, ttl))) => Some(Hit {
					max: bucket.max,
					count,
					ttl,
					scope: bucket.scope,
				}),
				Ok(Err(error)) => {
					tracing::error!(error = %error, "API rate limiter Redis error — failing open");
					None
				}
				Err(_) => {
					tracing::error!("API rate limiter Redis timed out — failing open");
					None
				}
			}
		}))
		.await;
		counted.into_iter().flatten().collect()
	}

	/// Seconds until the IP may authenticate again, when it is over the
	/// failed-authentication limit.
	async fn auth_fail_blocked(&self, key: &str) -> anyhow::Result<Option<i64>> {
		let failures = self.redis.get_i64(key).await?.unwrap_or(0);
		if failures < self.auth_fail_max {
			return Ok(None);
		}
		Ok(Some(self.redis.ttl(key).await?.max(1)))
	}

	fn auth_fail_response(&self, retry_after: i64) -> Response {
		let mut response = ApiError::new(429, "Too many failed authentication attempts")
			.why(format!(
				"This client sent more than {} requests with invalid credentials in {}s.",
				self.auth_fail_max, self.auth_fail_window_seconds
			))
			.fix(format!(
				"Check your API key or sign in again, then retry in {retry_after} second(s)."
			))
			.link(USAGE_LIMITS_DOCS)
			.into_response();
		set_headers(
			response.headers_mut(),
			rate_limit_headers(self.auth_fail_max, 0, retry_after, Some(retry_after)),
		);
		response
	}

	fn limited_response(&self, hit: &Hit) -> Response {
		let who = match hit.scope {
			Scope::Client => "This client",
			Scope::Ip => "This IP address",
		};
		let reset_seconds = hit.reset_seconds();
		ApiError::new(429, "Too many requests")
			.why(format!(
				"{who} exceeded {} API requests per {}s.",
				hit.max, self.window_seconds
			))
			.fix(format!(
				"Wait {reset_seconds} second(s) before retrying, and pace requests using the ratelimit-remaining and ratelimit-reset headers."
			))
			.link(USAGE_LIMITS_DOCS)
			.into_response()
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
	/// Per credential, or per IP for anonymous requests.
	Client,
	/// Every request from the IP.
	Ip,
}

struct Bucket {
	key: String,
	max: i64,
	scope: Scope,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hit {
	max: i64,
	count: i64,
	ttl: i64,
	scope: Scope,
}

impl Hit {
	fn limited(&self) -> bool {
		self.count > self.max
	}

	fn remaining(&self) -> i64 {
		self.max - self.count
	}

	fn reset_seconds(&self) -> i64 {
		self.ttl.max(1)
	}

	fn headers(&self) -> Vec<(&'static str, String)> {
		let reset = self.reset_seconds();
		rate_limit_headers(
			self.max,
			self.remaining(),
			reset,
			self.limited().then_some(reset),
		)
	}
}

/// The bucket that decides the response and its headers: a limited one
/// (the longest wait first), else the one with the fewest requests left.
fn stricter(hits: &[Hit]) -> Option<&Hit> {
	hits.iter()
		.max_by_key(|hit| (hit.limited(), -hit.remaining(), hit.ttl))
}

/// Counts one hit in a fixed window and returns `(count, seconds_left)`.
pub(crate) async fn consume(
	redis: &Redis,
	key: &str,
	window_seconds: i64,
) -> anyhow::Result<(i64, i64)> {
	let count = redis.incr(key).await?;
	if count == 1 {
		redis.expire(key, window_seconds).await?;
	}
	// A key without an expiry would count forever; re-arm the window.
	let mut ttl = redis.ttl(key).await?;
	if ttl < 0 {
		redis.expire(key, window_seconds).await?;
		ttl = window_seconds;
	}
	Ok((count, ttl))
}

fn hash32(value: &str) -> String {
	sha256_hex(value)[..32].to_string()
}

/// One bucket per credential, so customers behind a shared IP are metered
/// fairly; anonymous traffic falls back to the client IP.
fn client_key(headers: &HeaderMap, ip: &str) -> String {
	if let Some(api_key) = extract_api_key(headers) {
		return format!("key:{}", hash32(&api_key));
	}
	if let Some(session) = extract_session_token(header(headers, "cookie")) {
		return format!("session:{}", hash32(&session));
	}
	format!("ip:{ip}")
}

/// Health probes skip the limiter: `GET /api/<service>/health`,
/// `GET /api/<service>/healthz` and `GET /healthz`, exactly. Anything else
/// that merely ends in `/health` (e.g. `DELETE /api/upload/v1/files/health`)
/// is limited like any request.
pub(crate) fn is_health_probe(method: &Method, path: &str) -> bool {
	if method != Method::GET {
		return false;
	}
	let path = normalized_path(path);
	if path == "/healthz" {
		return true;
	}
	path.strip_prefix("/api/")
		.and_then(|rest| rest.split_once('/'))
		.is_some_and(|(service, probe)| {
			!service.is_empty() && matches!(probe, "health" | "healthz")
		})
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

/// Sets `headers` unless the response already has them: routes with
/// stricter limiters set their own values.
fn set_headers(target: &mut HeaderMap, headers: Vec<(&'static str, String)>) {
	for (name, value) in headers {
		let name = HeaderName::from_static(name);
		if !target.contains_key(&name)
			&& let Ok(value) = HeaderValue::from_str(&value)
		{
			target.insert(name, value);
		}
	}
}

pub async fn rate_limit(
	State(limiter): State<Arc<RateLimit>>,
	request: Request,
	next: Next,
) -> Response {
	if is_health_probe(request.method(), request.uri().path()) {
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

	let peer = request
		.extensions()
		.get::<ConnectInfo<SocketAddr>>()
		.map(|info| info.0.ip());
	let ip = limiter
		.client_ip
		.resolve(headers, peer)
		.map_or_else(|| "unknown".to_string(), |ip| ip.to_string());
	let fail_key = format!("{AUTH_FAIL_PREFIX}:{ip}");
	let relayed = limiter.is_per_ip_exempt(request.uri().path());

	// Checked first, so a blocked client costs no credential lookup.
	if !relayed
		&& let Ok(Ok(Some(retry_after))) =
			tokio::time::timeout(REDIS_DEADLINE, limiter.auth_fail_blocked(&fail_key)).await
	{
		return limiter.auth_fail_response(retry_after);
	}

	let buckets = limiter.buckets(headers, &ip, relayed);
	let hits = limiter.hit_all(&buckets).await;
	let decisive = stricter(&hits).copied();

	let mut response = match &decisive {
		Some(hit) if hit.limited() => limiter.limited_response(hit),
		_ => next.run(request).await,
	};
	if !relayed && response.status() == StatusCode::UNAUTHORIZED {
		let counted = tokio::time::timeout(
			REDIS_DEADLINE,
			consume(&limiter.redis, &fail_key, limiter.auth_fail_window_seconds),
		)
		.await;
		if !matches!(counted, Ok(Ok(_))) {
			tracing::error!("Failed-authentication counter unavailable — not counted");
		}
	}
	if let Some(hit) = decisive {
		set_headers(response.headers_mut(), hit.headers());
	}
	response
}

#[cfg(test)]
mod tests {
	use std::sync::atomic::{AtomicUsize, Ordering};

	use axum::{
		Router,
		body::Body,
		middleware::from_fn_with_state,
		routing::{any, get},
	};
	use tower::ServiceExt as _;

	use super::*;

	#[test]
	fn buckets_by_credential_then_ip() {
		let mut headers = HeaderMap::new();
		assert_eq!(client_key(&headers, "10.0.0.1"), "ip:10.0.0.1");
		headers.insert("cookie", "reloop.session_token=tok.sig".parse().unwrap());
		assert_eq!(
			client_key(&headers, "10.0.0.1"),
			format!("session:{}", hash32("tok"))
		);
		headers.insert("x-api-key", "rl_prod_abc".parse().unwrap());
		assert_eq!(
			client_key(&headers, "10.0.0.1"),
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

	#[test]
	fn exempts_only_health_probes() {
		for path in [
			"/api/upload/health",
			"/api/upload/health/",
			"/api/upload/healthz",
			"/healthz",
		] {
			assert!(is_health_probe(&Method::GET, path), "{path}");
		}
		assert!(!is_health_probe(&Method::DELETE, "/api/upload/health"));
		assert!(!is_health_probe(&Method::POST, "/healthz"));
		for path in [
			"/api/upload/v1/files/health",
			"/api/x/v1/health",
			"/api//health",
			"/health",
			"/api/health",
			"/api/upload/healthcheck",
		] {
			assert!(!is_health_probe(&Method::GET, path), "{path}");
		}
	}

	fn hit(max: i64, count: i64, ttl: i64, scope: Scope) -> Hit {
		Hit {
			max,
			count,
			ttl,
			scope,
		}
	}

	#[test]
	fn the_stricter_bucket_decides() {
		let client = hit(600, 10, 50, Scope::Client);
		let ip = hit(3000, 2900, 20, Scope::Ip);
		assert_eq!(stricter(&[client, ip]), Some(&ip));
		let client = hit(600, 590, 50, Scope::Client);
		assert_eq!(stricter(&[client, ip]), Some(&client));
		let limited_ip = hit(3000, 3001, 20, Scope::Ip);
		assert_eq!(stricter(&[client, limited_ip]), Some(&limited_ip));
		let limited_client = hit(600, 601, 50, Scope::Client);
		assert_eq!(
			stricter(&[limited_client, limited_ip]),
			Some(&limited_client)
		);
		assert_eq!(stricter(&[]), None);
	}

	// End to end against the local Redis (`bun docker:up`); skipped without it.

	fn limiter(redis: Redis, max: i64, ip_max: i64, auth_fail_max: i64) -> Arc<RateLimit> {
		Arc::new(RateLimit {
			redis,
			max,
			ip_max,
			window_seconds: 60,
			auth_fail_max,
			auth_fail_window_seconds: 60,
			internal_secret: Some("s3cret".into()),
			client_ip: ClientIpPolicy::default(),
			per_ip_exempt_paths: Vec::new(),
		})
	}

	async fn local_redis() -> Option<Redis> {
		let redis = Redis::open("redis://:reloop123@localhost:6379").unwrap();
		if redis.ping().await.is_err() {
			eprintln!("skipping: Redis not reachable");
			return None;
		}
		Some(redis)
	}

	/// A random documentation-range IP, so runs never share buckets.
	fn random_ip() -> String {
		let [a, b] = rand::random::<[u8; 2]>();
		format!("198.18.{a}.{b}")
	}

	async fn cleanup(redis: &Redis, ip: &str, extra: &[String]) {
		let mut keys = vec![
			format!("{IP_TOTAL_PREFIX}:{ip}"),
			format!("{AUTH_FAIL_PREFIX}:{ip}"),
			format!("{KEY_PREFIX}:ip:{ip}"),
		];
		keys.extend_from_slice(extra);
		let _: () = redis::AsyncCommands::del(&mut redis.conn().await.unwrap(), keys)
			.await
			.unwrap();
	}

	struct TestApp {
		router: Router,
		reached: Arc<AtomicUsize>,
	}

	fn app(limiter: Arc<RateLimit>) -> TestApp {
		let reached = Arc::new(AtomicUsize::new(0));
		let counter = reached.clone();
		let router = Router::new()
			.route(
				"/api/test/private",
				any(move || {
					let counter = counter.clone();
					async move {
						counter.fetch_add(1, Ordering::SeqCst);
						ApiError::unauthenticated()
					}
				}),
			)
			.route("/api/test/ok", get(|| async { "ok" }))
			.route("/api/test/health", any(|| async { "ok" }))
			.route("/api/test/v1/files/health", any(|| async { "ok" }))
			.layer(from_fn_with_state(limiter, rate_limit));
		TestApp { router, reached }
	}

	async fn send(app: &TestApp, method: Method, path: &str, pairs: &[(&str, &str)]) -> Response {
		let mut request = Request::builder().method(method).uri(path);
		for (name, value) in pairs {
			request = request.header(*name, *value);
		}
		app.router
			.clone()
			.oneshot(request.body(Body::empty()).unwrap())
			.await
			.unwrap()
	}

	fn header_of<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
		response.headers().get(name).and_then(|v| v.to_str().ok())
	}

	async fn json(response: Response) -> serde_json::Value {
		let body = axum::body::to_bytes(response.into_body(), usize::MAX)
			.await
			.unwrap();
		serde_json::from_slice(&body).unwrap()
	}

	#[tokio::test]
	async fn invented_keys_hit_the_ip_ceiling() {
		let Some(redis) = local_redis().await else {
			return;
		};
		let ip = random_ip();
		let app = app(limiter(redis.clone(), 600, 3, 100));
		let forwarded = format!("6.6.6.6, {ip}");
		let mut keys = Vec::new();
		for n in 0..4 {
			let api_key = format!("rl_invented_{ip}_{n}");
			keys.push(format!("{KEY_PREFIX}:key:{}", hash32(&api_key)));
			let response = send(
				&app,
				Method::GET,
				"/api/test/ok",
				&[("x-forwarded-for", &forwarded), ("x-api-key", &api_key)],
			)
			.await;
			// The IP bucket (3) is stricter than each key's (600).
			assert_eq!(header_of(&response, "ratelimit-limit"), Some("3"));
			if n < 3 {
				assert_eq!(response.status(), 200);
				assert_eq!(
					header_of(&response, "ratelimit-remaining"),
					Some((2 - n).to_string().as_str())
				);
			} else {
				assert_eq!(response.status(), 429);
				assert!(header_of(&response, "retry-after").is_some());
				let body = json(response).await;
				assert_eq!(body["message"], "Too many requests");
				assert_eq!(
					body["why"],
					"This IP address exceeded 3 API requests per 60s."
				);
			}
		}
		// The spoofed left-most entry got no bucket.
		assert_eq!(redis.get_i64("rl:api:ipall:6.6.6.6").await.unwrap(), None);
		cleanup(&redis, &ip, &keys).await;
	}

	#[tokio::test]
	async fn throttles_failed_auth_before_the_handler() {
		let Some(redis) = local_redis().await else {
			return;
		};
		let ip = random_ip();
		let app = app(limiter(redis.clone(), 600, 3000, 2));
		let sent = [("x-forwarded-for", ip.as_str())];
		for _ in 0..2 {
			let response = send(&app, Method::GET, "/api/test/private", &sent).await;
			assert_eq!(response.status(), 401);
		}
		let blocked = send(&app, Method::GET, "/api/test/ok", &sent).await;
		assert_eq!(blocked.status(), 429);
		assert_eq!(header_of(&blocked, "ratelimit-limit"), Some("2"));
		assert_eq!(header_of(&blocked, "ratelimit-remaining"), Some("0"));
		assert!(header_of(&blocked, "retry-after").is_some());
		let body = json(blocked).await;
		assert_eq!(body["message"], "Too many failed authentication attempts");
		assert_eq!(body["code"], "rate_limited");
		send(&app, Method::GET, "/api/test/private", &sent).await;
		assert_eq!(app.reached.load(Ordering::SeqCst), 2);
		cleanup(&redis, &ip, &[]).await;
	}

	#[tokio::test]
	async fn per_ip_exempt_paths_skip_ip_limits() {
		let Some(redis) = local_redis().await else {
			return;
		};
		let ip = random_ip();
		let mut relayed = Arc::into_inner(limiter(redis.clone(), 600, 1, 1)).unwrap();
		relayed.per_ip_exempt_paths = vec!["/api/test/private".into()];
		assert!(relayed.is_per_ip_exempt("/api/test/private"));
		assert!(!relayed.is_per_ip_exempt("/api/test/private/x"));
		let app = app(Arc::new(relayed));
		let sent = [("x-forwarded-for", ip.as_str())];
		// Neither the failed-auth throttle (1) nor the IP ceiling (1) applies.
		for _ in 0..3 {
			let response = send(&app, Method::GET, "/api/test/private", &sent).await;
			assert_eq!(response.status(), 401);
			assert_eq!(header_of(&response, "ratelimit-limit"), Some("600"));
		}
		assert_eq!(app.reached.load(Ordering::SeqCst), 3);
		// Other paths still count against the IP.
		assert_eq!(
			send(&app, Method::GET, "/api/test/ok", &sent)
				.await
				.status(),
			200
		);
		assert_eq!(
			send(&app, Method::GET, "/api/test/ok", &sent)
				.await
				.status(),
			429
		);
		cleanup(&redis, &ip, &[]).await;
	}

	#[tokio::test]
	async fn health_exemption_is_exact() {
		let Some(redis) = local_redis().await else {
			return;
		};
		let ip = random_ip();
		let app = app(limiter(redis.clone(), 600, 3000, 30));
		let sent = [("x-forwarded-for", ip.as_str())];
		let probe = send(&app, Method::GET, "/api/test/health", &sent).await;
		assert_eq!(header_of(&probe, "ratelimit-limit"), None);
		for (method, path) in [
			(Method::DELETE, "/api/test/health"),
			(Method::DELETE, "/api/test/v1/files/health"),
			(Method::GET, "/api/test/v1/files/health"),
		] {
			let response = send(&app, method, path, &sent).await;
			assert_eq!(
				header_of(&response, "ratelimit-limit"),
				Some("600"),
				"{path}"
			);
		}
		let internal = send(
			&app,
			Method::GET,
			"/api/test/ok",
			&[("x-forwarded-for", &ip), ("x-internal-secret", "s3cret")],
		)
		.await;
		assert_eq!(header_of(&internal, "ratelimit-limit"), None);
		cleanup(&redis, &ip, &[]).await;
	}

	#[tokio::test]
	async fn fails_open_without_redis() {
		let app = app(limiter(
			Redis::open("redis://127.0.0.1:1").unwrap(),
			1,
			1,
			1,
		));
		for _ in 0..3 {
			let response = send(
				&app,
				Method::GET,
				"/api/test/private",
				&[("x-forwarded-for", "198.18.0.1")],
			)
			.await;
			assert_eq!(response.status(), 401);
			assert_eq!(header_of(&response, "ratelimit-limit"), None);
		}
	}
}
