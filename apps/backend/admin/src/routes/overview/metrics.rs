//! `GET /v1/overview/metrics`: the console Overview's KPIs, each for the
//! selected range and the equal range before it.
//!
//! Ranges are rolling (`now - 7|30|90 days` to `now`), so the current and
//! previous ranges are the same length and comparable mid-day; the
//! analytics charts use whole UTC days instead. Six queries run at once
//! (one scan of `email_log` serves the deliverability totals, the flagged
//! organizations and the active senders), and the response is cached in
//! Redis for a minute per range (`admin:overview:metrics:v1:<range>`).

use axum::{Json, extract::State};
use chrono::{Duration, NaiveDateTime};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use sqlx::PgPool;

use super::{
	db::{
		self, AbuseCounts, BillingCounts, DeliveryHealth, EmailTotals, GrowthCounts, MetricsWindow,
	},
	models::{
		AbuseMetrics, ActivationRates, AnalyticsQuery, AnalyticsRange, BillingMetrics, CountPair,
		DeliverabilityMetrics, GrowthMetrics, OverviewMetricsResponse, PlanMix, RatePair,
		SendHealth, SuspectCounts,
	},
	utc_day_start,
};
use crate::{
	audit::now_millis,
	extract::QueryParams,
	models::iso,
	routes::spam::{HighRiskSummary, high_risk_summary},
	state::AppState,
};

/// Seconds a computed response is served from Redis.
pub const CACHE_TTL_SECONDS: u64 = 60;

/// Pending emails older than this with no event count as stuck.
const STUCK_AFTER_MINUTES: i64 = 15;

/// Redis key (under the `admin:` prefix) of a range's cached response.
pub fn cache_key(range: AnalyticsRange) -> String {
	let range = match range {
		AnalyticsRange::Days7 => "7d",
		AnalyticsRange::Days30 => "30d",
		AnalyticsRange::Days90 => "90d",
	};
	format!("overview:metrics:v1:{range}")
}

/// The rolling range ending at `now` and the equal range before it.
pub fn metrics_window(now: NaiveDateTime, days: i64) -> MetricsWindow {
	let from = now - Duration::days(days);
	MetricsWindow {
		previous_from: from - Duration::days(days),
		from,
		to: now,
	}
}

/// `part / whole`, 0 when `whole` is 0 (no sends, no new organizations).
pub fn ratio(part: i64, whole: i64) -> f64 {
	if whole <= 0 {
		0.0
	} else {
		part as f64 / whole as f64
	}
}

fn pair(current: i64, previous: i64) -> CountPair {
	CountPair { current, previous }
}

fn rates(part: CountPair, whole: CountPair) -> RatePair {
	RatePair {
		current: ratio(part.current, whole.current),
		previous: ratio(part.previous, whole.previous),
	}
}

pub fn deliverability(e: &EmailTotals, h: &DeliveryHealth) -> DeliverabilityMetrics {
	let sent = pair(e.sent, e.sent_previous);
	let delivered = pair(e.delivered, e.delivered_previous);
	let bounced = pair(e.bounced, e.bounced_previous);
	let complained = pair(e.complained, e.complained_previous);
	let deferred = pair(h.deferred, h.deferred_previous);
	let failed = pair(e.failed, e.failed_previous);
	DeliverabilityMetrics {
		sent,
		delivered,
		bounced,
		complained,
		deferred,
		failed,
		delivery_rate: rates(delivered, sent),
		bounce_rate: rates(bounced, sent),
		complaint_rate: rates(complained, sent),
		deferral_rate: rates(deferred, sent),
		failure_rate: rates(failed, sent),
		health: SendHealth {
			failed_injects_last_hour: h.failed_injects_last_hour,
			failed_injects_today: h.failed_injects_today,
			outcome_unknown_pending: h.outcome_unknown_pending,
			stuck_pending: h.stuck_pending,
		},
	}
}

pub fn abuse(e: &EmailTotals, a: &AbuseCounts, risk: HighRiskSummary) -> AbuseMetrics {
	AbuseMetrics {
		flagged_orgs: pair(e.flagged, e.flagged_previous),
		flagged_orgs_top: e.flagged_top.0.clone(),
		high_risk_orgs: risk.high_or_critical,
		high_risk_scanned: risk.scanned,
		open_suspects: SuspectCounts {
			users: a.suspect_users,
			organizations: a.suspect_orgs,
			total: a.suspect_users + a.suspect_orgs,
		},
		auto_paused_senders: a.auto_paused_senders,
		blocked_domains: a.blocked_domains,
		suspended_orgs: a.suspended_orgs,
		sending_pauses: pair(a.pauses, a.pauses_previous),
	}
}

pub fn growth(e: &EmailTotals, g: &GrowthCounts) -> GrowthMetrics {
	let new_orgs = pair(g.new_orgs, g.new_orgs_previous);
	GrowthMetrics {
		signups: pair(g.signups, g.signups_previous),
		new_orgs,
		activation: ActivationRates {
			domain_verified: rates(pair(g.verified, g.verified_previous), new_orgs),
			first_send_within_24h: rates(
				pair(e.first_send_24h, e.first_send_24h_previous),
				new_orgs,
			),
		},
		active_senders: pair(e.active_senders, e.active_senders_previous),
	}
}

/// Fills the fixed plan keys; an unknown plan id is ignored.
pub fn plan_mix(rows: &[(String, i64)]) -> PlanMix {
	let mut mix = PlanMix::default();
	for (plan, count) in rows {
		match plan.as_str() {
			"free" => mix.free += count,
			"payg" => mix.payg += count,
			"individual" => mix.individual += count,
			"startup" => mix.startup += count,
			"enterprise" => mix.enterprise += count,
			_ => {}
		}
	}
	mix
}

pub fn billing(b: &BillingCounts) -> BillingMetrics {
	BillingMetrics {
		paying_orgs: b.paying_orgs,
		plan_mix: plan_mix(&b.plan_mix.0),
		credits_used: pair(b.credits_used, b.credits_used_previous),
		prepaid_credits_purchased: pair(b.prepaid_purchased, b.prepaid_purchased_previous),
	}
}

/// Every metric for `range` ending at `now`, straight from Postgres.
pub async fn load_metrics(
	pool: &PgPool,
	range: AnalyticsRange,
	now: NaiveDateTime,
) -> sqlx::Result<OverviewMetricsResponse> {
	let w = metrics_window(now, range.days());
	let (email, health, abuse_counts, growth_counts, billing_counts, risk) = tokio::try_join!(
		db::email_totals(pool, w, now - Duration::days(7), now - Duration::days(14)),
		db::delivery_health(
			pool,
			w,
			now - Duration::hours(1),
			utc_day_start(now),
			now - Duration::minutes(STUCK_AFTER_MINUTES),
		),
		db::abuse_counts(pool, w),
		db::growth_counts(pool, w),
		db::billing_counts(pool, w),
		high_risk_summary(pool, now),
	)?;
	Ok(OverviewMetricsResponse {
		range,
		from: iso(&w.from),
		to: iso(&w.to),
		previous_from: iso(&w.previous_from),
		deliverability: deliverability(&email, &health),
		abuse: abuse(&email, &abuse_counts, risk),
		growth: growth(&email, &growth_counts),
		billing: billing(&billing_counts),
	})
}

/// Platform KPIs for the Overview: deliverability, abuse, growth and billing
///
/// Platform admin only. `range` (`7d`, `30d` default, `90d`) is a rolling
/// window ending now; each counted metric returns `{current, previous}` for
/// it and the equal window before it, rates are ratios (0-1) over `sent`
/// (0 when nothing was sent). `deliverability.health`, the abuse snapshot
/// counts, `payingOrgs` and `planMix` are point-in-time values. Abuse
/// thresholds: at least 100 sends and a bounce rate above 5% or a complaint
/// rate above 0.1%; the top list has at most ten organizations. Responses are
/// cached for 60 seconds per range.
#[utoipa::path(
	get,
	path = "/v1/overview/metrics",
	tag = "Admin",
	operation_id = "getApiAdminV1OverviewMetrics",
	params(AnalyticsQuery),
	responses(
		(status = 200, body = OverviewMetricsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_overview_metrics(
	AuthAdmin(_ctx): AuthAdmin,
	State(state): State<AppState>,
	QueryParams(query): QueryParams<AnalyticsQuery>,
) -> ApiResult<Json<OverviewMetricsResponse>> {
	let range = query.range.unwrap_or_default();
	let key = cache_key(range);
	if let Some(cached) = state.cache.get::<OverviewMetricsResponse>(&key).await {
		return Ok(Json(cached));
	}
	let metrics = load_metrics(&state.db, range, now_millis())
		.await
		.map_err(ApiError::internal)?;
	state
		.cache
		.set(&key, &metrics, Some(CACHE_TTL_SECONDS))
		.await;
	Ok(Json(metrics))
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;
	use serde_json::json;
	use sqlx::types::Json as SqlJson;

	use super::*;
	use crate::{extract::parse_query, routes::overview::models::FlaggedOrganization};

	fn at(y: i32, m: u32, d: u32, h: u32) -> NaiveDateTime {
		NaiveDate::from_ymd_opt(y, m, d)
			.unwrap()
			.and_hms_opt(h, 0, 0)
			.unwrap()
	}

	#[test]
	fn ratio_is_zero_without_a_denominator() {
		assert_eq!(ratio(5, 0), 0.0);
		assert_eq!(ratio(0, 0), 0.0);
		assert_eq!(ratio(3, -1), 0.0);
		assert_eq!(ratio(1, 4), 0.25);
		assert_eq!(ratio(4, 4), 1.0);
	}

	#[test]
	fn window_is_rolling_and_previous_is_equal_length() {
		let now = at(2026, 12, 16, 15);
		let w = metrics_window(now, 7);
		assert_eq!(w.to, now);
		assert_eq!(w.from, at(2026, 12, 9, 15));
		assert_eq!(w.previous_from, at(2026, 12, 2, 15));
		let w = metrics_window(now, 90);
		assert_eq!(w.from - w.previous_from, w.to - w.from);
	}

	#[test]
	fn range_parses_with_30d_default_and_rejects_others() {
		let q: AnalyticsQuery = parse_query("").unwrap();
		assert_eq!(q.range.unwrap_or_default(), AnalyticsRange::Days30);
		let q: AnalyticsQuery = parse_query("range=90d").unwrap();
		assert_eq!(q.range, Some(AnalyticsRange::Days90));
		for bad in ["range=1y", "range=7", "range="] {
			assert_eq!(parse_query::<AnalyticsQuery>(bad).unwrap_err().status, 422);
		}
	}

	#[test]
	fn cache_keys_differ_per_range() {
		assert_eq!(cache_key(AnalyticsRange::Days7), "overview:metrics:v1:7d");
		assert_eq!(cache_key(AnalyticsRange::Days30), "overview:metrics:v1:30d");
		assert_eq!(cache_key(AnalyticsRange::Days90), "overview:metrics:v1:90d");
	}

	#[test]
	fn deliverability_rates_are_over_sent() {
		let e = EmailTotals {
			sent: 200,
			delivered: 150,
			bounced: 20,
			complained: 2,
			failed: 10,
			sent_previous: 0,
			delivered_previous: 0,
			..Default::default()
		};
		let h = DeliveryHealth {
			deferred: 30,
			deferred_previous: 4,
			stuck_pending: 2,
			..Default::default()
		};
		let d = deliverability(&e, &h);
		assert_eq!(d.delivery_rate.current, 0.75);
		assert_eq!(d.bounce_rate.current, 0.1);
		assert_eq!(d.complaint_rate.current, 0.01);
		assert_eq!(d.deferral_rate.current, 0.15);
		assert_eq!(d.failure_rate.current, 0.05);
		// Nothing sent before: every previous rate is 0, not NaN.
		assert_eq!(d.deferral_rate.previous, 0.0);
		assert_eq!(d.delivery_rate.previous, 0.0);
		assert_eq!(
			d.deferred,
			CountPair {
				current: 30,
				previous: 4
			}
		);
		assert_eq!(d.health.stuck_pending, 2);
	}

	#[test]
	fn activation_rates_are_over_new_orgs() {
		let g = GrowthCounts {
			new_orgs: 4,
			new_orgs_previous: 0,
			verified: 1,
			verified_previous: 0,
			..Default::default()
		};
		let e = EmailTotals {
			first_send_24h: 2,
			active_senders: 7,
			active_senders_previous: 5,
			..Default::default()
		};
		let out = growth(&e, &g);
		assert_eq!(out.activation.domain_verified.current, 0.25);
		assert_eq!(out.activation.first_send_within_24h.current, 0.5);
		assert_eq!(out.activation.domain_verified.previous, 0.0);
		assert_eq!(
			out.active_senders,
			CountPair {
				current: 7,
				previous: 5
			}
		);
	}

	#[test]
	fn plan_mix_fills_known_keys() {
		let mix = plan_mix(&[
			("free".into(), 10),
			("startup".into(), 2),
			("payg".into(), 1),
			("mystery".into(), 99),
		]);
		assert_eq!(
			serde_json::to_value(mix).unwrap(),
			json!({ "free": 10, "payg": 1, "individual": 0, "startup": 2, "enterprise": 0 })
		);
	}

	#[test]
	fn response_round_trips_through_the_cache_format() {
		let e = EmailTotals {
			sent: 120,
			bounced: 10,
			flagged: 1,
			flagged_top: SqlJson(vec![FlaggedOrganization {
				organization_id: "org_1".into(),
				name: "Acme".into(),
				sent: 120,
				bounce_rate: 10.0 / 120.0,
				complaint_rate: 0.0,
			}]),
			..Default::default()
		};
		let response = OverviewMetricsResponse {
			range: AnalyticsRange::Days7,
			from: "2026-12-09T15:00:00.000Z".into(),
			to: "2026-12-16T15:00:00.000Z".into(),
			previous_from: "2026-12-02T15:00:00.000Z".into(),
			deliverability: deliverability(&e, &DeliveryHealth::default()),
			abuse: abuse(&e, &AbuseCounts::default(), HighRiskSummary::default()),
			growth: growth(&e, &GrowthCounts::default()),
			billing: BillingMetrics::default(),
		};
		let value = serde_json::to_value(&response).unwrap();
		assert_eq!(value["range"], "7d");
		assert_eq!(value["previousFrom"], "2026-12-02T15:00:00.000Z");
		assert_eq!(
			value["deliverability"]["sent"],
			json!({ "current": 120, "previous": 0 })
		);
		assert_eq!(
			value["abuse"]["flaggedOrgsTop"][0]["organizationId"],
			json!("org_1")
		);
		assert_eq!(
			value["growth"]["activation"]["firstSendWithin24h"],
			json!({ "current": 0.0, "previous": 0.0 })
		);
		assert_eq!(value["billing"]["planMix"]["payg"], 0);
		let back: OverviewMetricsResponse = serde_json::from_value(value.clone()).unwrap();
		assert_eq!(serde_json::to_value(back).unwrap(), value);
	}
}
