//! Overview routes, ported from `routes/admin/overview/overview.route.ts`,
//! `overview.controllers.ts` and `overview-analytics.controllers.ts`.
//!
//! Changes from TS: "today" starts at UTC midnight (TS used the server's
//! local time zone; timestamps are stored in UTC), and the KPI counts are
//! read in one round trip, scanning `email_log` once per period instead of
//! once per status.

mod db;
#[cfg(test)]
mod db_tests;
mod metrics;
mod models;

use std::collections::HashMap;

use axum::{Json, Router, extract::State, routing::get};
use chrono::{Duration, NaiveDateTime, Utc};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use sqlx::PgPool;
use utoipa::OpenApi;

use self::{
	db::{Created, OverviewCounts},
	metrics::get_overview_metrics,
	models::{
		AnalyticsQuery, AnalyticsRange, AttentionItem, AttentionSeverity, CreditCounts,
		DailyBucket, DomainCounts, DomainStatusCounts, EmailCounts, OrganizationCounts,
		OverviewAnalyticsResponse, OverviewMetricsResponse, OverviewResponse, SupportCounts,
		TotalsPair,
	},
};
use crate::{extract::QueryParams, state::AppState};

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(
	paths(get_overview, get_overview_analytics, metrics::get_overview_metrics),
	components(schemas(OverviewResponse, OverviewAnalyticsResponse, OverviewMetricsResponse))
)]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/overview", get(get_overview))
		.route("/v1/overview/analytics", get(get_overview_analytics))
		.route("/v1/overview/metrics", get(get_overview_metrics))
}

/// Midnight UTC of the day `now` falls in.
fn utc_day_start(now: NaiveDateTime) -> NaiveDateTime {
	now.date().and_hms_opt(0, 0, 0).unwrap_or(now)
}

/// The "needs attention" cards, most urgent first, as TS built them.
pub fn attention_items(c: &OverviewCounts) -> Vec<AttentionItem> {
	let mut items = Vec::new();
	let mut push = |count: i64,
	                id: &'static str,
	                severity: AttentionSeverity,
	                title: &'static str,
	                description: &'static str,
	                href: &'static str| {
		if count > 0 {
			items.push(AttentionItem {
				id,
				severity,
				title,
				description,
				href,
				count,
			});
		}
	};
	use AttentionSeverity::{Critical, Info, Warning};
	if c.support_unread > 0 {
		push(
			c.support_unread,
			"support-unread",
			Critical,
			"Unread support messages",
			"Customers are waiting for a reply.",
			"/support",
		);
	} else {
		push(
			c.open_support,
			"support-open",
			Info,
			"Open support conversations",
			"Active threads that may need follow-up.",
			"/support",
		);
	}
	push(
		c.domains_failed,
		"domains-failed",
		Critical,
		"Failed domains",
		"DNS or verification failures blocking sending.",
		"/domains?status=failed",
	);
	push(
		c.emails_failed_today,
		"emails-failed",
		Warning,
		"Failed emails today",
		"Delivery failures across the platform.",
		"/emails?status=failed",
	);
	push(
		c.emails_bounced_today,
		"emails-bounced",
		Warning,
		"Bounced emails today",
		"Review bounce rate and suppression health.",
		"/emails?status=bounced",
	);
	push(
		c.domains_suspended,
		"domains-suspended",
		Info,
		"Suspended domains",
		"Domains currently blocked from sending.",
		"/domains?status=suspended",
	);
	push(
		c.orgs_suspended,
		"orgs-suspended",
		Info,
		"Suspended organizations",
		"Accounts currently suspended by admins.",
		"/organizations?status=suspended",
	);
	push(
		c.low_credit_orgs,
		"credits-low",
		Warning,
		"Low credit balances",
		"Active orgs with ≤100 credits remaining.",
		"/organizations",
	);
	items
}

/// Platform overview KPIs
///
/// Platform admin only. Counts of users, organizations, domains, today's
/// email outcomes, remaining credits and support load, the cards that need
/// attention, and the eight latest admin audit entries.
#[utoipa::path(
	get,
	path = "/v1/overview",
	tag = "Admin",
	operation_id = "getApiAdminV1Overview",
	responses(
		(status = 200, body = OverviewResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_overview(
	AuthAdmin(_ctx): AuthAdmin,
	State(db): State<PgPool>,
) -> ApiResult<Json<OverviewResponse>> {
	let start_of_day = utc_day_start(Utc::now().naive_utc());
	let (counts, recent_audit) = tokio::try_join!(
		db::overview_counts(&db, start_of_day),
		db::recent_audit(&db),
	)
	.map_err(ApiError::internal)?;
	Ok(Json(OverviewResponse {
		users: counts.users,
		organizations: OrganizationCounts {
			total: counts.orgs_total,
			active: counts.orgs_active,
			suspended: counts.orgs_suspended,
		},
		domains: DomainCounts {
			total: counts.domains_total,
			active: counts.domains_active,
			failed: counts.domains_failed,
			suspended: counts.domains_suspended,
		},
		emails: EmailCounts {
			sent_today: counts.emails_sent_today,
			bounced_today: counts.emails_bounced_today,
			failed_today: counts.emails_failed_today,
		},
		credits: CreditCounts {
			total_remaining: counts.credits_remaining,
		},
		support: SupportCounts {
			open_conversations: counts.open_support,
			unread_messages: counts.support_unread,
		},
		attention: attention_items(&counts),
		recent_audit,
	}))
}

/// `(from, to, previous_from)`: `days` whole UTC days ending with today
/// (inclusive), and the same length before it.
pub fn analytics_window(
	now: NaiveDateTime,
	days: i64,
) -> (NaiveDateTime, NaiveDateTime, NaiveDateTime) {
	let to = utc_day_start(now) + Duration::days(1);
	let from = to - Duration::days(days);
	(from, to, from - Duration::days(days))
}

/// One bucket per day of `[from, from + days)`, filled from the grouped rows.
/// Rows for days outside the window are ignored.
pub fn daily_buckets(
	from: NaiveDateTime,
	days: i64,
	email_rows: &[(String, String, i64)],
	created: [&[(String, i64)]; 3],
) -> Vec<DailyBucket> {
	let mut buckets: Vec<DailyBucket> = (0..days)
		.map(|i| DailyBucket {
			date: (from + Duration::days(i)).format("%Y-%m-%d").to_string(),
			..Default::default()
		})
		.collect();
	let index: HashMap<String, usize> = buckets
		.iter()
		.enumerate()
		.map(|(i, b)| (b.date.clone(), i))
		.collect();
	for (day, outcome, value) in email_rows {
		let Some(bucket) = index.get(day).map(|&i| &mut buckets[i]) else {
			continue;
		};
		match outcome.as_str() {
			"delivered" => bucket.delivered += value,
			"bounced" => bucket.bounced += value,
			"failed" => bucket.failed += value,
			_ => bucket.other += value,
		}
	}
	for (which, rows) in created.iter().enumerate() {
		for (day, value) in *rows {
			let Some(bucket) = index.get(day).map(|&i| &mut buckets[i]) else {
				continue;
			};
			match which {
				0 => bucket.users += value,
				1 => bucket.organizations += value,
				_ => bucket.domains += value,
			}
		}
	}
	buckets
}

fn domain_status_counts(rows: &[(String, i64)]) -> DomainStatusCounts {
	let mut counts = DomainStatusCounts::default();
	for (status, value) in rows {
		match status.as_str() {
			"pending" => counts.pending = *value,
			"verifying" => counts.verifying = *value,
			"active" => counts.active = *value,
			"suspended" => counts.suspended = *value,
			"failed" => counts.failed = *value,
			_ => {}
		}
	}
	counts
}

/// Platform analytics: daily email outcomes, growth, domain status and top senders
///
/// Platform admin only. `range` (`7d`, `30d` default, `90d`) is a window of
/// whole UTC days ending today. Returns per-day email outcomes and signups,
/// totals for the window and the one before it, live domains by status, the
/// newest domains and the six organizations that sent the most.
#[utoipa::path(
	get,
	path = "/v1/overview/analytics",
	tag = "Admin",
	operation_id = "getApiAdminV1OverviewAnalytics",
	params(AnalyticsQuery),
	responses(
		(status = 200, body = OverviewAnalyticsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_overview_analytics(
	AuthAdmin(_ctx): AuthAdmin,
	State(db): State<PgPool>,
	QueryParams(query): QueryParams<AnalyticsQuery>,
) -> ApiResult<Json<OverviewAnalyticsResponse>> {
	let range: AnalyticsRange = query.range.unwrap_or_default();
	let days = range.days();
	let (from, to, previous_from) = analytics_window(Utc::now().naive_utc(), days);

	let (
		email_rows,
		user_rows,
		org_rows,
		domain_rows,
		current,
		previous,
		status_rows,
		recent_domains,
		top_organizations,
	) = tokio::try_join!(
		db::email_outcomes_by_day(&db, from, to),
		db::created_by_day(&db, Created::Users, from, to),
		db::created_by_day(&db, Created::Organizations, from, to),
		db::created_by_day(&db, Created::Domains, from, to),
		db::period_totals(&db, from, to),
		db::period_totals(&db, previous_from, from),
		db::domain_status_counts(&db),
		db::recent_domains(&db),
		db::top_organizations(&db, from, to),
	)
	.map_err(ApiError::internal)?;

	Ok(Json(OverviewAnalyticsResponse {
		range,
		from,
		to,
		totals: TotalsPair { current, previous },
		daily: daily_buckets(
			from,
			days,
			&email_rows,
			[&user_rows, &org_rows, &domain_rows],
		),
		domain_status: domain_status_counts(&status_rows),
		recent_domains,
		top_organizations,
	}))
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;
	use serde_json::json;

	use super::*;
	use crate::extract::parse_query;

	fn at(y: i32, m: u32, d: u32, h: u32) -> NaiveDateTime {
		NaiveDate::from_ymd_opt(y, m, d)
			.unwrap()
			.and_hms_opt(h, 0, 0)
			.unwrap()
	}

	#[test]
	fn attention_orders_and_skips_zeroes() {
		let none = attention_items(&OverviewCounts::default());
		assert!(none.is_empty());

		let counts = OverviewCounts {
			open_support: 3,
			domains_failed: 1,
			emails_bounced_today: 2,
			low_credit_orgs: 4,
			..Default::default()
		};
		let ids: Vec<_> = attention_items(&counts).iter().map(|a| a.id).collect();
		assert_eq!(
			ids,
			[
				"support-open",
				"domains-failed",
				"emails-bounced",
				"credits-low"
			]
		);

		// Unread wins over open, with critical severity.
		let unread = OverviewCounts {
			open_support: 3,
			support_unread: 5,
			..Default::default()
		};
		let items = attention_items(&unread);
		assert_eq!(items.len(), 1);
		assert_eq!(
			serde_json::to_value(&items[0]).unwrap(),
			json!({
				"id": "support-unread", "severity": "critical",
				"title": "Unread support messages",
				"description": "Customers are waiting for a reply.",
				"href": "/support", "count": 5
			})
		);
	}

	#[test]
	fn window_is_whole_utc_days_ending_today() {
		let (from, to, previous) = analytics_window(at(2026, 12, 15, 17), 7);
		assert_eq!(to, at(2026, 12, 16, 0));
		assert_eq!(from, at(2026, 12, 9, 0));
		assert_eq!(previous, at(2026, 12, 2, 0));
	}

	#[test]
	fn buckets_cover_every_day_and_ignore_outside_rows() {
		let from = at(2026, 12, 13, 0);
		let emails = vec![
			("2026-12-13".to_string(), "delivered".to_string(), 4),
			("2026-12-15".to_string(), "other".to_string(), 1),
			("2026-12-15".to_string(), "failed".to_string(), 2),
			("2026-12-20".to_string(), "bounced".to_string(), 9),
		];
		let users = vec![("2026-12-14".to_string(), 2)];
		let domains = vec![("2026-12-13".to_string(), 1)];
		let daily = daily_buckets(from, 3, &emails, [&users, &[], &domains]);
		assert_eq!(
			daily.iter().map(|d| d.date.as_str()).collect::<Vec<_>>(),
			["2026-12-13", "2026-12-14", "2026-12-15"]
		);
		assert_eq!(daily[0].delivered, 4);
		assert_eq!(daily[0].domains, 1);
		assert_eq!(daily[1].users, 2);
		assert_eq!(daily[2].failed, 2);
		assert_eq!(daily[2].other, 1);
		assert_eq!(daily.iter().map(|d| d.bounced).sum::<i64>(), 0);
	}

	#[test]
	fn ranges_parse_like_the_typebox_union() {
		let q: AnalyticsQuery = parse_query("range=7d").unwrap();
		assert_eq!(q.range, Some(AnalyticsRange::Days7));
		let q: AnalyticsQuery = parse_query("").unwrap();
		assert_eq!(q.range.unwrap_or_default().days(), 30);
		assert_eq!(
			parse_query::<AnalyticsQuery>("range=1y")
				.unwrap_err()
				.status,
			422
		);
		assert_eq!(
			serde_json::to_value(AnalyticsRange::Days90).unwrap(),
			json!("90d")
		);
	}

	#[test]
	fn domain_statuses_fill_known_keys() {
		let counts = domain_status_counts(&[("active".into(), 3), ("failed".into(), 1)]);
		assert_eq!(
			serde_json::to_value(counts).unwrap(),
			json!({ "pending": 0, "verifying": 0, "active": 3, "suspended": 0, "failed": 1 })
		);
	}
}
