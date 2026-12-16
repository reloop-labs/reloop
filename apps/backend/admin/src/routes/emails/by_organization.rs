//! `GET /v1/emails/by-organization`: who is sending, one row per
//! organization with its email outcomes in a window (the console's
//! "Sending today" screen).
//!
//! One grouped scan of `email_log` gives the page (with its sending
//! domains) and the platform totals; the page's open abuse events are then
//! read for its organizations only. Responses are cached in Redis for
//! [`CACHE_TTL_SECONDS`] per parameter set
//! (`admin:emails:by-org:v2:<since>:<until>:<sort>:<order>:<limit>:<offset>:<q>`).

use std::collections::HashMap;

use axum::{Json, extract::State};
use chrono::{DurationRound, NaiveDateTime, TimeDelta};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use sqlx::PgPool;

use super::{
	db,
	models::{
		ByOrganizationParams, ByOrganizationQuery, ByOrganizationResponse, OrganizationEmailRow,
	},
	window::parse_window,
};
use crate::{
	audit::now_millis,
	extract::{QueryParams, check_query_length, contains_pattern, default_page},
	models::iso,
	state::AppState,
};

/// Seconds a computed response is served from Redis.
pub const CACHE_TTL_SECONDS: u64 = 30;
/// Longest window, in days.
pub const MAX_WINDOW_DAYS: i64 = 31;

/// `part / whole`, 0 without a denominator.
pub fn ratio(part: i64, whole: i64) -> f64 {
	if whole <= 0 {
		0.0
	} else {
		part as f64 / whole as f64
	}
}

/// Validates the query against `now`. `since` is rounded down to the
/// minute so requests a few seconds apart share a cache entry and a result.
pub fn by_organization_params(
	query: &ByOrganizationQuery,
	now: NaiveDateTime,
) -> Result<ByOrganizationParams, ApiError> {
	let page = default_page(query.limit, query.offset)?;
	let window = parse_window(
		query.since.as_deref(),
		query.until.as_deref(),
		true,
		MAX_WINDOW_DAYS,
		now,
	)?;
	let since = window
		.since
		.ok_or_else(|| ApiError::internal("since validated"))?;
	let since = since.duration_trunc(TimeDelta::minutes(1)).unwrap_or(since);
	let pattern = match query.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
		Some(q) => {
			check_query_length(q)?;
			Some(contains_pattern(q))
		}
		None => None,
	};
	Ok(ByOrganizationParams {
		since,
		until: window.until.unwrap_or(now),
		pattern,
		sort: query.sort.unwrap_or_default(),
		order: query.order.unwrap_or_default(),
		limit: page.limit,
		offset: page.offset,
	})
}

/// Redis key (under `admin:`) of a parameter set. An absent `until` is
/// keyed as `now`, so "until now" shares an entry for the TTL. `q` goes
/// last: it is the only part that can contain `:`; it is lowercased, as
/// `ILIKE` ignores case, so "Acme" and "acme" share an entry.
pub fn cache_key(params: &ByOrganizationParams, until_given: bool) -> String {
	let until = if until_given {
		params.until.and_utc().timestamp_millis().to_string()
	} else {
		"now".into()
	};
	format!(
		"emails:by-org:v2:{}:{until}:{}:{}:{}:{}:{}",
		params.since.and_utc().timestamp_millis(),
		params.sort.as_str(),
		params.order.as_str(),
		params.limit,
		params.offset,
		params.pattern.as_deref().unwrap_or_default().to_lowercase(),
	)
}

/// The rollup for `params`, uncached, stamped with `generated_at`.
pub async fn load_by_organization(
	db: &PgPool,
	params: &ByOrganizationParams,
	generated_at: NaiveDateTime,
) -> sqlx::Result<ByOrganizationResponse> {
	let rollup = db::organization_rollup(db, params).await?;
	let rows = rollup.items.0;
	let ids: Vec<String> = rows.iter().map(|r| r.organization_id.clone()).collect();
	let abuse = if ids.is_empty() {
		Vec::new()
	} else {
		db::open_abuse_counts(db, &ids, params.since.and_utc(), params.until.and_utc()).await?
	};
	let abuse_by_org: HashMap<String, i64> = abuse.into_iter().collect();
	let items = rows
		.into_iter()
		.map(|r| OrganizationEmailRow {
			open_abuse_events: abuse_by_org.get(&r.organization_id).copied().unwrap_or(0),
			top_domains: r.top_domains,
			delivery_rate: ratio(r.delivered, r.sent),
			bounce_rate: ratio(r.bounced, r.sent),
			failure_rate: ratio(r.failed, r.sent),
			last_sent_at: iso(&r.last_sent_at),
			organization_id: r.organization_id,
			name: r.name,
			slug: r.slug,
			plan: r.plan,
			status: r.status,
			restricted: r.restricted,
			is_suspect: r.is_suspect,
			sent: r.sent,
			delivered: r.delivered,
			pending: r.pending,
			bounced: r.bounced,
			failed: r.failed,
			complained: r.complained,
		})
		.collect();
	Ok(ByOrganizationResponse {
		items,
		total: rollup.total,
		max_sent: rollup.max_sent,
		totals: rollup.totals,
		generated_at: iso(&generated_at),
	})
}

/// Email sent per organization in a time window
///
/// Platform admin only. One row per organization that created at least one
/// email in `[since, until)`, with counts by current status (`delivered`;
/// `pending` is pending or accepted without a final outcome; `complained` is
/// a spam complaint), ratios over `sent` (0 to 1, 0 when nothing was sent),
/// the newest email's time, up to three sending domains and the abuse events
/// raised in the window that are still open. `since` is required (ISO 8601,
/// at most 90 days ago, rounded down to the minute); `until` defaults to now
/// and the window spans at most 31 days. `q` matches the organization's
/// name, id or slug. Sorted by `sort` (default `sent`) and `order` (default
/// `desc`), ties by organization id. `total` counts the organizations
/// matching `q`; `totals` covers every organization in the window,
/// regardless of `q` and paging; `maxSent` is the busiest matching
/// organization's `sent`. Every status count adds up to `sent` except
/// `archived` (none today); `deliveryRate` excludes spam complaints. Cached
/// for 30 seconds; `generatedAt` says when the numbers were computed.
#[utoipa::path(
	get,
	path = "/v1/emails/by-organization",
	tag = "Admin",
	operation_id = "getApiAdminV1EmailsByOrganization",
	params(ByOrganizationQuery),
	responses(
		(status = 200, body = ByOrganizationResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_emails_by_organization(
	AuthAdmin(_ctx): AuthAdmin,
	State(state): State<AppState>,
	QueryParams(query): QueryParams<ByOrganizationQuery>,
) -> ApiResult<Json<ByOrganizationResponse>> {
	let now = now_millis();
	let params = by_organization_params(&query, now)?;
	let until_given = query.until.as_deref().is_some_and(|u| !u.trim().is_empty());
	let key = cache_key(&params, until_given);
	if let Some(cached) = state.cache.get::<ByOrganizationResponse>(&key).await {
		return Ok(Json(cached));
	}
	let response = load_by_organization(&state.db, &params, now)
		.await
		.map_err(ApiError::internal)?;
	state
		.cache
		.set(&key, &response, Some(CACHE_TTL_SECONDS))
		.await;
	Ok(Json(response))
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;

	use super::*;
	use crate::{
		extract::parse_query,
		routes::emails::models::{
			ByOrganizationSort, ByOrganizationTotals, DomainSent, EmailListFilter, SortOrder,
		},
	};

	fn now() -> NaiveDateTime {
		NaiveDate::from_ymd_opt(2026, 12, 16)
			.unwrap()
			.and_hms_opt(12, 0, 0)
			.unwrap()
	}

	fn params(query: &str) -> Result<ByOrganizationParams, ApiError> {
		by_organization_params(&parse_query(query)?, now())
	}

	#[test]
	fn query_parses_with_defaults() {
		let p = params("since=2026-12-16T00:00:30.500Z").unwrap();
		assert_eq!(p.since.to_string(), "2026-12-16 00:00:00");
		assert_eq!(p.until, now());
		assert_eq!(p.sort, ByOrganizationSort::Sent);
		assert_eq!(p.order, SortOrder::Desc);
		assert_eq!((p.limit, p.offset), (50, 0));
		assert_eq!(p.pattern, None);

		let p = params(
			"since=2026-12-01T00:00:00Z&until=2026-12-02T00:00:00Z&q=%20acme_%20&sort=bounceRate&order=asc&limit=200&offset=10",
		)
		.unwrap();
		assert_eq!(p.pattern.as_deref(), Some("%acme\\_%"));
		assert_eq!(p.sort, ByOrganizationSort::BounceRate);
		assert_eq!(p.order, SortOrder::Asc);
		assert_eq!((p.limit, p.offset), (200, 10));
		assert_eq!(p.until.to_string(), "2026-12-02 00:00:00");
		let p = params("since=2026-12-01T00:00:00Z&sort=lastSentAt").unwrap();
		assert_eq!(p.sort, ByOrganizationSort::LastSentAt);
	}

	#[test]
	fn invalid_queries_are_422() {
		for bad in [
			"",
			"since=",
			"since=yesterday",
			"since=2026-08-01T00:00:00Z",
			"since=2026-12-10T00:00:00Z&until=2026-12-09T00:00:00Z",
			"since=2026-11-01T00:00:00Z&until=2026-12-10T00:00:00Z",
			"since=2026-12-16T00:00:00Z&sort=name",
			"since=2026-12-16T00:00:00Z&order=up",
			"since=2026-12-16T00:00:00Z&limit=201",
			"since=2026-12-16T00:00:00Z&limit=0",
			"since=2026-12-16T00:00:00Z&offset=-1",
		] {
			assert_eq!(params(bad).unwrap_err().status, 422, "{bad}");
		}
		let long = format!(
			"since=2026-12-16T00:00:00Z&q={}",
			"x".repeat(crate::extract::MAX_QUERY_LENGTH + 1)
		);
		assert_eq!(params(&long).unwrap_err().status, 422);
	}

	#[test]
	fn cache_keys_cover_every_parameter() {
		let a = params("since=2026-12-16T00:00:10Z").unwrap();
		let b = params("since=2026-12-16T00:00:50Z").unwrap();
		// The same minute shares an entry.
		assert_eq!(cache_key(&a, false), cache_key(&b, false));
		assert_eq!(
			cache_key(&a, false),
			"emails:by-org:v2:1797379200000:now:sent:desc:50:0:"
		);
		let variants = [
			"since=2026-12-16T00:01:00Z",
			"since=2026-12-16T00:00:00Z&until=2026-12-16T06:00:00Z",
			"since=2026-12-16T00:00:00Z&q=acme",
			"since=2026-12-16T00:00:00Z&sort=failed",
			"since=2026-12-16T00:00:00Z&order=asc",
			"since=2026-12-16T00:00:00Z&limit=10",
			"since=2026-12-16T00:00:00Z&offset=50",
		];
		let mut keys: Vec<String> = variants
			.iter()
			.map(|q| cache_key(&params(q).unwrap(), q.contains("until")))
			.collect();
		keys.push(cache_key(&a, false));
		// ILIKE ignores case, so case variants share an entry.
		assert_eq!(
			cache_key(&params("since=2026-12-16T00:00:00Z&q=Acme").unwrap(), false),
			cache_key(&params("since=2026-12-16T00:00:00Z&q=aCME").unwrap(), false),
		);
		let count = keys.len();
		keys.sort();
		keys.dedup();
		assert_eq!(keys.len(), count);
	}

	#[test]
	fn response_round_trips_through_the_cache_format() {
		let response = ByOrganizationResponse {
			items: vec![OrganizationEmailRow {
				organization_id: "org_1".into(),
				name: "Acme".into(),
				slug: "acme".into(),
				plan: "free".into(),
				status: "active".into(),
				restricted: false,
				is_suspect: true,
				open_abuse_events: 2,
				sent: 4,
				delivered: 2,
				pending: 1,
				bounced: 1,
				failed: 0,
				complained: 0,
				delivery_rate: 0.5,
				bounce_rate: 0.25,
				failure_rate: 0.0,
				last_sent_at: "2026-12-16T10:00:00.000Z".into(),
				top_domains: vec![DomainSent {
					domain: "acme.test".into(),
					sent: 4,
				}],
			}],
			total: 1,
			max_sent: 4,
			totals: ByOrganizationTotals {
				sent: 4,
				organizations: 1,
				..Default::default()
			},
			generated_at: "2026-12-16T10:00:05.000Z".into(),
		};
		let value = serde_json::to_value(&response).unwrap();
		assert_eq!(value["items"][0]["openAbuseEvents"], 2);
		assert_eq!(value["items"][0]["lastSentAt"], "2026-12-16T10:00:00.000Z");
		assert_eq!(value["items"][0]["topDomains"][0]["domain"], "acme.test");
		assert_eq!(value["totals"]["organizations"], 1);
		assert_eq!(value["maxSent"], 4);
		assert_eq!(value["generatedAt"], "2026-12-16T10:00:05.000Z");
		let back: ByOrganizationResponse = serde_json::from_value(value).unwrap();
		assert_eq!(back, response);
	}

	/// Seeds three organizations' email in a two-second window 70-odd days
	/// back (where nothing else sends) and checks the rollup. Opt-in:
	/// `ADMIN_DB_TESTS=1 cargo test -p be-admin`.
	#[tokio::test]
	async fn rollup_groups_counts_and_sorts_organizations() {
		crate::test_db::with_db(|fx| async move {
			let db = &fx.state.db;
			let tag = fx.tag.clone();
			let owner = fx.new_user("roll_owner", "user").await;
			let alpha = fx.new_org("alpha").await;
			let bee = fx.new_org("bee").await;
			let cee = fx.new_org("cee").await;
			sqlx::query(
				"UPDATE organization SET restricted_at = now(), is_suspect = true WHERE id = $1",
			)
			.bind(&bee)
			.execute(db)
			.await
			.unwrap();

			let jitter = i64::from(tag.as_bytes()[tag.len() - 1] % 60);
			let since =
				(now_millis() - chrono::Duration::days(77) - chrono::Duration::minutes(jitter))
					.duration_trunc(TimeDelta::minutes(1))
					.unwrap();
			let until = since + chrono::Duration::seconds(2);

			let mut seq = 0;
			let domain = async |org: &str, name: &str| {
				let id = format!("dom_{tag}_{name}");
				sqlx::query(
					"INSERT INTO domain (id, domain, organization_id, user_id) VALUES ($1, $2, $3, $4)",
				)
				.bind(&id)
				.bind(format!("{name}.{tag}.test"))
				.bind(org)
				.bind(&owner)
				.execute(db)
				.await
				.unwrap();
				id
			};
			let a1 = domain(&alpha, "a1").await;
			let a2 = domain(&alpha, "a2").await;
			let a3 = domain(&alpha, "a3").await;
			let a4 = domain(&alpha, "a4").await;
			let b1 = domain(&bee, "b1").await;
			let c1 = domain(&cee, "c1").await;

			let mut email = async |org: &str, domain_id: &str, status: &str, at: NaiveDateTime| {
				seq += 1;
				sqlx::query(
					"INSERT INTO email_log (id, message_id, organization_id, domain_id, from_email, \
					 to_emails, subject, status, created_at, updated_at) \
					 VALUES ($1, $1, $2, $3, 'x@example.test', '[]'::jsonb, 's', $4::email_status, $5, $5)",
				)
				.bind(format!("el_{tag}_{seq}"))
				.bind(org)
				.bind(domain_id)
				.bind(status)
				.bind(at)
				.execute(db)
				.await
				.unwrap();
			};
			let ms = |n: i64| since + chrono::Duration::milliseconds(n);
			// alpha: 6 in the window over four domains.
			email(&alpha, &a1, "delivered", ms(10)).await;
			email(&alpha, &a1, "delivered", ms(20)).await;
			email(&alpha, &a1, "bounced", ms(30)).await;
			email(&alpha, &a2, "delivered", ms(40)).await;
			email(&alpha, &a3, "sent", ms(50)).await;
			email(&alpha, &a4, "pending", ms(1500)).await;
			// Outside the window on both sides.
			email(&alpha, &a1, "delivered", until).await;
			email(
				&alpha,
				&a1,
				"delivered",
				since - chrono::Duration::milliseconds(1),
			)
			.await;
			// bee: 3.
			email(&bee, &b1, "failed", ms(100)).await;
			email(&bee, &b1, "spam", ms(200)).await;
			email(&bee, &b1, "delivered", ms(300)).await;
			// cee: 2, both bounced.
			email(&cee, &c1, "bounced", ms(400)).await;
			email(&cee, &c1, "bounced", ms(500)).await;

			for (n, (status, at)) in [
				("open", ms(100)),
				("open", ms(900)),
				("dismissed", ms(100)),
				("open", until + chrono::Duration::seconds(5)),
			]
			.into_iter()
			.enumerate()
			{
				sqlx::query(
					"INSERT INTO abuse_event (id, organization_id, source, severity, action, status, created_at) \
					 VALUES ($1, $2, 'api', 'high', 'blocked', $3, $4)",
				)
				.bind(format!("abe_{tag}_{n}"))
				.bind(&bee)
				.bind(status)
				.bind(at.and_utc())
				.execute(db)
				.await
				.unwrap();
			}

			let run = async |extra: &str| {
				let query = format!("since={}&until={}{extra}", iso(&since), iso(&until));
				let params =
					by_organization_params(&parse_query(&query).unwrap(), now_millis()).unwrap();
				load_by_organization(db, &params, now_millis())
					.await
					.unwrap()
			};
			let ids = |r: &ByOrganizationResponse| {
				r.items
					.iter()
					.map(|i| i.organization_id.clone())
					.collect::<Vec<_>>()
			};
			let expected_totals = ByOrganizationTotals {
				sent: 11,
				delivered: 4,
				pending: 2,
				bounced: 3,
				failed: 1,
				complained: 1,
				organizations: 3,
			};

			let r = run("").await;
			assert_eq!(ids(&r), [alpha.clone(), bee.clone(), cee.clone()]);
			assert_eq!((r.total, r.max_sent), (3, 6));
			assert_eq!(r.totals, expected_totals);
			let a = &r.items[0];
			assert_eq!(
				(
					a.sent,
					a.delivered,
					a.pending,
					a.bounced,
					a.failed,
					a.complained
				),
				(6, 3, 2, 1, 0, 0)
			);
			assert_eq!(a.delivery_rate, 0.5);
			assert_eq!(a.bounce_rate, 1.0 / 6.0);
			assert_eq!(a.failure_rate, 0.0);
			assert_eq!(a.last_sent_at, iso(&ms(1500)));
			assert_eq!((a.plan.as_str(), a.status.as_str()), ("free", "active"));
			assert!(!a.restricted && !a.is_suspect);
			assert_eq!(a.open_abuse_events, 0);
			assert_eq!(
				a.top_domains,
				[
					DomainSent {
						domain: format!("a1.{tag}.test"),
						sent: 3
					},
					DomainSent {
						domain: format!("a2.{tag}.test"),
						sent: 1
					},
					DomainSent {
						domain: format!("a3.{tag}.test"),
						sent: 1
					},
				]
			);
			let b = &r.items[1];
			assert_eq!((b.sent, b.delivered, b.failed, b.complained), (3, 1, 1, 1));
			assert!(b.restricted && b.is_suspect);
			assert_eq!(b.open_abuse_events, 2);
			assert_eq!(b.failure_rate, 1.0 / 3.0);
			assert_eq!(r.items[2].bounce_rate, 1.0);

			let r = run("&sort=bounceRate").await;
			assert_eq!(ids(&r), [cee.clone(), alpha.clone(), bee.clone()]);
			let r = run("&sort=sent&order=asc").await;
			assert_eq!(ids(&r), [cee.clone(), bee.clone(), alpha.clone()]);
			let r = run("&sort=lastSentAt").await;
			assert_eq!(ids(&r), [alpha.clone(), cee.clone(), bee.clone()]);
			let r = run("&sort=failed&limit=1").await;
			assert_eq!(ids(&r), std::slice::from_ref(&bee));
			// The busiest sender is off this page; the scale still uses it.
			assert_eq!((r.total, r.max_sent), (3, 6));
			assert_eq!(r.items[0].top_domains.len(), 1);

			// q narrows the page and its count, never the totals.
			let r = run(&format!("&q={}", format!("{tag}_BEE").to_uppercase())).await;
			assert_eq!(ids(&r), std::slice::from_ref(&bee));
			assert_eq!((r.total, r.max_sent), (1, 3));
			assert_eq!(r.totals, expected_totals);
			let r = run("&q=no-such-org-at-all").await;
			assert!(r.items.is_empty());
			assert_eq!((r.total, r.max_sent, r.totals.sent), (0, 0, 11));

			// Paging.
			let r = run("&limit=1&offset=1").await;
			assert_eq!(ids(&r), std::slice::from_ref(&bee));
			let r = run("&offset=10").await;
			assert!(r.items.is_empty());
			assert_eq!((r.total, r.totals.organizations), (3, 3));

			// The list's window filter sees the same rows.
			let filter = EmailListFilter {
				organization_id: Some(alpha.clone()),
				since: Some(since),
				until: Some(until),
				..Default::default()
			};
			assert_eq!(db::count_emails(db, &filter).await.unwrap(), 6);
			let newest = db::list_emails(db, &filter, 1, 0).await.unwrap();
			assert_eq!(newest.len(), 1);
			assert!(newest[0].organization_name.is_some());
		})
		.await;
	}
}
