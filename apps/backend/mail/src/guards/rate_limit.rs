//! `middleware/rate-limiter.ts` (`checkRateLimit`): the send endpoints' own
//! multi-layer limiter on raw Redis keys, INCR (or INCRBY) + EXPIRE per
//! fixed window:
//!
//! | Layer | Key | Charge |
//! | --- | --- | --- |
//! | IP (skipped for internal auth) | `rl:send:ip:<ip>` | 1 |
//! | organization | `rl:send:org:<org>` | `cost` |
//! | organization-daily (count only for plans without a daily cap) | `rl:send:org-day:<org>` | `cost` |
//! | global | `rl:send:global` | `cost` |
//! | user (when there is one) | `rl:send:user:<user>` | 1 |
//!
//! Returns `ratelimit-*` / `x-ratelimit-*` headers for the tightest layer
//! plus `x-reloop-daily-quota` / `x-reloop-monthly-quota`; a 429 carries
//! them too, with `retry-after`. Fail-open: a Redis error lets the request
//! through (with the monthly quota header).

use std::net::IpAddr;

use axum::http::HeaderMap;
use futures_util::future::join_all;
use reloop_service::{
	ApiError,
	auth::AuthType,
	cache::Redis,
	middleware::{client_ip::client_ip, rate_limit::rate_limit_headers},
};
use sqlx::PgPool;

use super::db;
use crate::{config::Config, errors, state::AppState};

/// Response headers to set, in order (`ratelimit-*`, `x-ratelimit-*`,
/// `retry-after`, `x-reloop-*`).
pub type ResponseHeaders = Vec<(String, String)>;

pub struct RateLimitInput<'a> {
	pub headers: &'a HeaderMap,
	/// The socket peer (`reloop_service::middleware::client_ip::peer_ip`).
	pub peer_ip: Option<IpAddr>,
	pub organization_id: &'a str,
	pub user_id: Option<&'a str>,
	pub auth_type: AuthType,
	/// Emails in this request (batch length; 1 otherwise).
	pub cost: i64,
}

/// The 429, with the headers that go on it (`err.rateLimitHeaders`).
#[derive(Debug)]
pub struct RateLimited {
	pub error: ApiError,
	pub headers: ResponseHeaders,
}

/// The Redis calls the limiter makes (raw keys), so tests can use a fake.
pub trait RateLimitRedis: Sync {
	fn increment(&self, key: &str) -> impl Future<Output = anyhow::Result<i64>> + Send;
	fn increment_by(
		&self,
		key: &str,
		amount: i64,
	) -> impl Future<Output = anyhow::Result<i64>> + Send;
	fn expire(&self, key: &str, seconds: i64) -> impl Future<Output = anyhow::Result<()>> + Send;
	fn ttl(&self, key: &str) -> impl Future<Output = anyhow::Result<i64>> + Send;
}

impl RateLimitRedis for Redis {
	async fn increment(&self, key: &str) -> anyhow::Result<i64> {
		Ok(self.incr(key).await?)
	}

	async fn increment_by(&self, key: &str, amount: i64) -> anyhow::Result<i64> {
		Ok(self.incr_by(key, amount).await?)
	}

	async fn expire(&self, key: &str, seconds: i64) -> anyhow::Result<()> {
		Redis::expire(self, key, seconds).await?;
		Ok(())
	}

	async fn ttl(&self, key: &str) -> anyhow::Result<i64> {
		Ok(Redis::ttl(self, key).await?)
	}
}

/// The quota reads (`loadMonthlyUsed`, `loadHasDailyCap`), both fail-open.
pub trait QuotaSource: Sync {
	/// `organization_credits.credits_used` of the active row; `None` when
	/// missing or on error.
	fn monthly_used(&self, organization_id: &str) -> impl Future<Output = Option<i64>> + Send;
	/// Whether the plan has a daily send cap: no plan row → true (Free);
	/// error → false.
	fn has_daily_cap(&self, organization_id: &str) -> impl Future<Output = bool> + Send;
}

impl QuotaSource for PgPool {
	async fn monthly_used(&self, organization_id: &str) -> Option<i64> {
		db::monthly_credits_used(self, organization_id)
			.await
			.ok()
			.flatten()
	}

	async fn has_daily_cap(&self, organization_id: &str) -> bool {
		match db::plan_daily_email_limit(self, organization_id).await {
			// No plan row yet means the org is provisioned on Free, which is capped.
			Ok(row) => row.is_none_or(|limit| limit.is_some()),
			Err(_) => false,
		}
	}
}

struct Layer {
	/// Human-readable name for error messages (e.g. "IP", "organization").
	name: &'static str,
	key: String,
	max: i64,
	window_seconds: i64,
	/// Count but never reject (keeps usage headers for uncapped plans).
	count_only: bool,
	/// Volume layer: charged once per email.
	per_email: bool,
}

struct LayerResult<'a> {
	layer: &'a Layer,
	count: i64,
	ttl: i64,
}

/// `checkLayer`: INCR (INCRBY for a cost other than 1), EXPIRE on the first
/// write into the window, then the TTL (the window when unset).
async fn check_layer<'a>(
	redis: &impl RateLimitRedis,
	layer: &'a Layer,
	cost: i64,
) -> anyhow::Result<LayerResult<'a>> {
	let count = if cost == 1 {
		redis.increment(&layer.key).await?
	} else {
		redis.increment_by(&layer.key, cost).await?
	};
	// First write into this window (count equals what we just added).
	if count == cost {
		redis.expire(&layer.key, layer.window_seconds).await?;
	}
	let ttl = redis.ttl(&layer.key).await?;
	let ttl = if ttl > 0 { ttl } else { layer.window_seconds };
	Ok(LayerResult { layer, count, ttl })
}

/// `Object.assign(target, source)`: an existing name keeps its position.
fn assign(target: &mut ResponseHeaders, source: impl IntoIterator<Item = (String, String)>) {
	for (name, value) in source {
		match target.iter_mut().find(|(k, _)| *k == name) {
			Some(entry) => entry.1 = value,
			None => target.push((name, value)),
		}
	}
}

fn limit_headers(
	limit: i64,
	remaining: i64,
	reset_seconds: i64,
	retry_after: Option<i64>,
) -> Vec<(String, String)> {
	rate_limit_headers(limit, remaining, reset_seconds, retry_after)
		.into_iter()
		.map(|(k, v)| (k.to_string(), v))
		.collect()
}

/// `buildReloopQuotaHeaders` (a key is omitted when its value is null).
fn quota_headers(daily_used: Option<i64>, monthly_used: Option<i64>) -> Vec<(String, String)> {
	let mut headers = Vec::new();
	if let Some(daily) = daily_used {
		headers.push(("x-reloop-daily-quota".to_string(), daily.max(0).to_string()));
	}
	if let Some(monthly) = monthly_used {
		headers.push((
			"x-reloop-monthly-quota".to_string(),
			monthly.max(0).to_string(),
		));
	}
	headers
}

/// `checkRateLimit`.
pub async fn check_rate_limit(
	state: &AppState,
	input: RateLimitInput<'_>,
) -> Result<ResponseHeaders, RateLimited> {
	check_rate_limit_with(&state.redis, &state.db, &state.config, input).await
}

/// [`check_rate_limit`] over any Redis and quota source.
pub async fn check_rate_limit_with(
	redis: &impl RateLimitRedis,
	quota: &impl QuotaSource,
	config: &Config,
	input: RateLimitInput<'_>,
) -> Result<ResponseHeaders, RateLimited> {
	let organization_id = input.organization_id;
	let mut response_headers: ResponseHeaders = Vec::new();

	// Quota headers are best-effort and independent of Redis RL success.
	let (monthly_used, has_daily_cap) = tokio::join!(
		quota.monthly_used(organization_id),
		quota.has_daily_cap(organization_id)
	);

	// The shared policy: the proxy's X-Forwarded-For entry, then the socket
	// peer. Client-written headers (cf-connecting-ip, x-real-ip) are ignored.
	let ip = client_ip(input.headers, input.peer_ip)
		.map_or_else(|| "unknown".to_string(), |ip| ip.to_string());

	let mut layers: Vec<Layer> = Vec::new();

	// Campaigns and automations inject from a shared egress IP. The IP
	// bucket is for public clients, not internal fan-out.
	if input.auth_type != AuthType::Internal {
		layers.push(Layer {
			name: "IP",
			key: format!("rl:send:ip:{ip}"),
			max: config.rate_limit_ip_max,
			window_seconds: config.rate_limit_ip_window_seconds,
			count_only: false,
			per_email: false,
		});
	}

	layers.push(Layer {
		name: "organization",
		key: format!("rl:send:org:{organization_id}"),
		max: config.rate_limit_org_max,
		window_seconds: config.rate_limit_org_window_seconds,
		count_only: false,
		per_email: true,
	});
	layers.push(Layer {
		name: "organization-daily",
		key: format!("rl:send:org-day:{organization_id}"),
		max: config.rate_limit_org_daily_max,
		window_seconds: 86400,
		count_only: !has_daily_cap,
		per_email: true,
	});
	layers.push(Layer {
		name: "global",
		key: "rl:send:global".to_string(),
		max: config.rate_limit_global_max,
		window_seconds: config.rate_limit_global_window_seconds,
		count_only: false,
		per_email: true,
	});

	if let Some(user_id) = input.user_id.filter(|u| !u.is_empty()) {
		layers.push(Layer {
			name: "user",
			key: format!("rl:send:user:{user_id}"),
			max: config.rate_limit_user_max,
			window_seconds: config.rate_limit_user_window_seconds,
			count_only: false,
			per_email: false,
		});
	}

	// `Promise.all`: every layer is charged, even when one fails.
	let outcomes = join_all(
		layers
			.iter()
			.map(|layer| check_layer(redis, layer, if layer.per_email { input.cost } else { 1 })),
	)
	.await;
	let results: Vec<LayerResult<'_>> = match outcomes.into_iter().collect() {
		Ok(results) => results,
		Err(error) => {
			tracing::error!(error = %error, "Rate limiter Redis error — failing open");
			// Still attach monthly quota when RL Redis fails.
			assign(&mut response_headers, quota_headers(None, monthly_used));
			return Ok(response_headers);
		}
	};

	// Tightest layer by usage ratio drives the primary ratelimit-* headers.
	let Some(first) = results.first() else {
		return Ok(response_headers);
	};
	let mut worst_ratio = 0.0_f64;
	let mut tightest = first;
	for result in &results {
		if result.layer.count_only {
			continue;
		}
		let ratio = result.count as f64 / result.layer.max as f64;
		if ratio > worst_ratio {
			worst_ratio = ratio;
			tightest = result;
		}
	}

	let remaining = (tightest.layer.max - tightest.count).max(0);
	assign(
		&mut response_headers,
		limit_headers(tightest.layer.max, remaining, tightest.ttl, None),
	);

	// Daily used quota from the org-day layer counter.
	let daily_used = results
		.iter()
		.find(|r| r.layer.name == "organization-daily")
		.map(|r| r.count);

	assign(
		&mut response_headers,
		quota_headers(daily_used, monthly_used),
	);

	for result in &results {
		if !result.layer.count_only && result.count > result.layer.max {
			let retry_after = result.ttl.max(1);
			assign(
				&mut response_headers,
				limit_headers(result.layer.max, 0, retry_after, Some(retry_after)),
			);
			assign(
				&mut response_headers,
				quota_headers(daily_used, monthly_used),
			);

			tracing::warn!(
				layer = result.layer.name,
				key = %result.layer.key,
				count = result.count,
				max = result.layer.max,
				retry_after,
				ip = %ip,
				organization_id,
				user_id = input.user_id,
				"Rate limit exceeded"
			);

			let error = errors::rate_limit_exceeded(result.layer.name, retry_after);
			// The catch block: add the monthly quota when it is missing.
			if !response_headers
				.iter()
				.any(|(k, v)| k == "x-reloop-monthly-quota" && !v.is_empty())
				&& monthly_used.is_some()
			{
				assign(&mut response_headers, quota_headers(None, monthly_used));
			}
			return Err(RateLimited {
				error,
				headers: response_headers,
			});
		}
	}

	Ok(response_headers)
}

#[cfg(test)]
mod tests {
	use std::{collections::HashMap, sync::Mutex};

	use super::*;
	use crate::config::test_config;

	struct MemoryRedis {
		counters: Mutex<HashMap<String, i64>>,
		ttl: i64,
		fail: bool,
	}

	impl MemoryRedis {
		fn new(ttl: i64) -> Self {
			Self {
				counters: Mutex::new(HashMap::new()),
				ttl,
				fail: false,
			}
		}

		fn get(&self, key: &str) -> Option<i64> {
			self.counters.lock().unwrap().get(key).copied()
		}
	}

	impl RateLimitRedis for MemoryRedis {
		async fn increment(&self, key: &str) -> anyhow::Result<i64> {
			self.increment_by(key, 1).await
		}

		async fn increment_by(&self, key: &str, amount: i64) -> anyhow::Result<i64> {
			if self.fail {
				anyhow::bail!("redis down");
			}
			let mut counters = self.counters.lock().unwrap();
			let next = counters.get(key).copied().unwrap_or(0) + amount;
			counters.insert(key.to_string(), next);
			Ok(next)
		}

		async fn expire(&self, _key: &str, _seconds: i64) -> anyhow::Result<()> {
			Ok(())
		}

		async fn ttl(&self, _key: &str) -> anyhow::Result<i64> {
			Ok(self.ttl)
		}
	}

	struct Quota {
		credits_used: Option<i64>,
		/// `Some(row)` where row is the plan's `daily_email_limit`.
		plan: Option<Option<i64>>,
	}

	impl QuotaSource for Quota {
		async fn monthly_used(&self, _: &str) -> Option<i64> {
			self.credits_used
		}

		async fn has_daily_cap(&self, _: &str) -> bool {
			self.plan.is_none_or(|limit| limit.is_some())
		}
	}

	const PRO: Quota = Quota {
		credits_used: Some(0),
		plan: Some(None),
	};

	fn headers(entries: &[(&'static str, &str)]) -> HeaderMap {
		let mut map = HeaderMap::new();
		for (k, v) in entries {
			map.insert(*k, v.parse().unwrap());
		}
		map
	}

	fn get<'a>(headers: &'a ResponseHeaders, name: &str) -> Option<&'a str> {
		headers
			.iter()
			.find(|(k, _)| k == name)
			.map(|(_, v)| v.as_str())
	}

	// ── rate-limiter-batch-cost.test.ts ──

	const BATCH_ORG: &str = "org_batch_cost";

	async fn send_batch(redis: &MemoryRedis, cost: i64) -> Result<ResponseHeaders, RateLimited> {
		let h = headers(&[("x-forwarded-for", "203.0.113.9")]);
		check_rate_limit_with(
			redis,
			&PRO,
			&test_config(),
			RateLimitInput {
				headers: &h,
				peer_ip: None,
				organization_id: BATCH_ORG,
				user_id: Some("user_1"),
				auth_type: AuthType::Apikey,
				cost,
			},
		)
		.await
	}

	#[tokio::test]
	async fn volume_layers_charge_per_email_request_layers_once() {
		let redis = MemoryRedis::new(60);
		send_batch(&redis, 10).await.unwrap();
		assert_eq!(redis.get(&format!("rl:send:org:{BATCH_ORG}")), Some(10));
		assert_eq!(redis.get(&format!("rl:send:org-day:{BATCH_ORG}")), Some(10));
		assert_eq!(redis.get("rl:send:global"), Some(10));
		assert_eq!(redis.get("rl:send:ip:203.0.113.9"), Some(1));
		assert_eq!(redis.get("rl:send:user:user_1"), Some(1));
	}

	#[tokio::test]
	async fn a_batch_over_the_per_minute_org_limit_is_rejected() {
		let redis = MemoryRedis::new(60);
		let err = send_batch(&redis, test_config().rate_limit_org_max + 1)
			.await
			.unwrap_err();
		assert_eq!(err.error.status.as_u16(), 429);
		assert_eq!(err.error.body.message, "Too Many Requests");
		assert_eq!(
			err.error.body.why.as_deref(),
			Some(
				"Rate limit exceeded on the organization layer. You have sent too many requests in the current time window."
			)
		);
		assert_eq!(get(&err.headers, "retry-after"), Some("60"));
		assert_eq!(get(&err.headers, "ratelimit-remaining"), Some("0"));
		assert_eq!(get(&err.headers, "ratelimit-limit"), Some("100"));
		assert_eq!(get(&err.headers, "x-reloop-monthly-quota"), Some("0"));
		assert_eq!(get(&err.headers, "x-reloop-daily-quota"), Some("101"));
	}

	#[tokio::test]
	async fn keys_the_ip_layer_on_the_proxy_entry_ignoring_forged_headers() {
		let redis = MemoryRedis::new(60);
		let h = headers(&[
			("cf-connecting-ip", "6.6.6.6"),
			("x-real-ip", "7.7.7.7"),
			("x-forwarded-for", "8.8.8.8, 203.0.113.9"),
		]);
		check_rate_limit_with(
			&redis,
			&PRO,
			&test_config(),
			RateLimitInput {
				headers: &h,
				peer_ip: Some("10.0.0.9".parse().unwrap()),
				organization_id: BATCH_ORG,
				user_id: None,
				auth_type: AuthType::Apikey,
				cost: 1,
			},
		)
		.await
		.unwrap();
		let counters = redis.counters.lock().unwrap();
		let ip_keys: Vec<&String> = counters
			.keys()
			.filter(|k| k.starts_with("rl:send:ip:"))
			.collect();
		assert_eq!(ip_keys, vec!["rl:send:ip:203.0.113.9"]);
	}

	#[tokio::test]
	async fn falls_back_to_the_socket_peer_without_a_proxy_header() {
		let redis = MemoryRedis::new(60);
		let h = headers(&[("cf-connecting-ip", "6.6.6.6")]);
		check_rate_limit_with(
			&redis,
			&PRO,
			&test_config(),
			RateLimitInput {
				headers: &h,
				peer_ip: Some("10.0.0.9".parse().unwrap()),
				organization_id: BATCH_ORG,
				user_id: None,
				auth_type: AuthType::Apikey,
				cost: 1,
			},
		)
		.await
		.unwrap();
		assert_eq!(redis.get("rl:send:ip:10.0.0.9"), Some(1));
		assert_eq!(redis.get("rl:send:ip:6.6.6.6"), None);
	}

	// ── rate-limiter-daily-cap.test.ts ──

	const DAILY_ORG: &str = "org_daily_cap";

	async fn send_daily(daily_email_limit: Option<i64>) -> Result<ResponseHeaders, RateLimited> {
		let redis = MemoryRedis::new(3600);
		// Sit just under the daily cap; the per-minute layers stay empty.
		redis.counters.lock().unwrap().insert(
			format!("rl:send:org-day:{DAILY_ORG}"),
			test_config().rate_limit_org_daily_max,
		);
		let h = headers(&[("x-forwarded-for", "203.0.113.7")]);
		check_rate_limit_with(
			&redis,
			&Quota {
				credits_used: Some(0),
				plan: Some(daily_email_limit),
			},
			&test_config(),
			RateLimitInput {
				headers: &h,
				peer_ip: None,
				organization_id: DAILY_ORG,
				user_id: None,
				auth_type: AuthType::Internal,
				cost: 1,
			},
		)
		.await
	}

	#[tokio::test]
	async fn rejects_a_free_org_past_the_daily_cap() {
		let err = send_daily(Some(200)).await.unwrap_err();
		assert_eq!(err.error.status.as_u16(), 429);
		assert_eq!(
			err.error.body.why.as_deref(),
			Some(
				"Rate limit exceeded on the organization-daily layer. You have sent too many requests in the current time window."
			)
		);
	}

	#[tokio::test]
	async fn lets_a_pro_org_send_past_it() {
		let headers = send_daily(None).await.unwrap();
		assert_eq!(
			get(&headers, "x-reloop-daily-quota"),
			Some(
				(test_config().rate_limit_org_daily_max + 1)
					.to_string()
					.as_str()
			)
		);
	}

	// ── behaviour around the tests ──

	#[tokio::test]
	async fn headers_follow_the_tightest_layer_in_ts_order() {
		let redis = MemoryRedis::new(42);
		let headers = send_batch(&redis, 50).await.unwrap();
		let names: Vec<&str> = headers.iter().map(|(k, _)| k.as_str()).collect();
		assert_eq!(
			names,
			[
				"ratelimit-limit",
				"ratelimit-remaining",
				"ratelimit-reset",
				"x-ratelimit-limit",
				"x-ratelimit-remaining",
				"x-ratelimit-reset",
				"x-reloop-daily-quota",
				"x-reloop-monthly-quota",
			]
		);
		// organization: 50/100 is tighter than global 50/500 and IP 1/20.
		assert_eq!(get(&headers, "ratelimit-limit"), Some("100"));
		assert_eq!(get(&headers, "ratelimit-remaining"), Some("50"));
		assert_eq!(get(&headers, "ratelimit-reset"), Some("42"));
	}

	#[tokio::test]
	async fn redis_errors_fail_open_with_the_monthly_quota() {
		let mut redis = MemoryRedis::new(60);
		redis.fail = true;
		let headers = send_batch(&redis, 1).await.unwrap();
		assert_eq!(
			headers,
			vec![("x-reloop-monthly-quota".to_string(), "0".to_string())]
		);
	}
}
