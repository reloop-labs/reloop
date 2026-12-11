//! `GET /v1/`: the organization's webhooks, newest first, with a 7-day
//! delivery health series per webhook.

use std::collections::HashMap;

use axum::{
	extract::{Query, State, rejection::QueryRejection},
	http::StatusCode,
	response::Response,
};
use chrono::{Days, NaiveDate, NaiveDateTime, Utc};
use reloop_service::{
	ApiError, ApiResult,
	auth::Auth,
	pagination::{decode_cursor, encode_cursor},
};

use super::Call;
use crate::{
	audit::RequestInfo,
	config::HEALTH_DAYS,
	db,
	models::{Health, WebhookListResponse, WebhookResponse},
	state::AppState,
	validate::{self, PageParams},
};

/// List webhooks
///
/// Lists webhooks for the active organization
#[utoipa::path(
	get,
	path = "/v1/",
	tag = "Webhooks",
	operation_id = "getApiWebhookV1",
	params(crate::models::ListWebhooksQueryDoc),
	responses(
		(status = 200, body = WebhookListResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_webhooks(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	params: Result<Query<PageParams>, QueryRejection>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result: ApiResult<WebhookListResponse> = async {
		let Ok(Query(params)) = params else {
			return Err(ApiError::validation("query", Vec::new()));
		};
		let query = validate::webhook_list_query(params)?;
		let after = query.cursor.as_deref().map(decode_cursor).transpose()?;
		let organization_id = call.organization_id();
		let status = query.status.as_deref();
		let limit = query.limit as i64;

		// One extra row tells whether another page follows.
		let (total, mut rows) = tokio::try_join!(
			db::count_webhooks(&state.db, organization_id, status),
			db::list_webhooks(
				&state.db,
				organization_id,
				status,
				after.as_ref(),
				limit + 1,
				query.offset() as i64,
			),
		)
		.map_err(ApiError::internal)?;
		let has_more = rows.len() as i64 > limit;
		rows.truncate(query.limit as usize);
		let next_cursor = match rows.last() {
			Some(last) if has_more => Some(encode_cursor(last.created_at, &last.id)),
			_ => None,
		};

		let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
		let today = Utc::now().date_naive();
		let since = window_start(today);
		let (mut events, health_rows) = tokio::try_join!(
			db::load_events(&state.db, &ids),
			db::delivery_health(&state.db, &ids, since),
		)
		.map_err(ApiError::internal)?;
		let mut health = build_health(&ids, today, health_rows);

		let webhooks = rows
			.into_iter()
			.map(|row| {
				let id = row.id.clone();
				let events = events.remove(&id).unwrap_or_default();
				WebhookResponse::masked(row, events)
					.with_health(health.remove(&id).unwrap_or_else(empty_health))
			})
			.collect();
		Ok(WebhookListResponse {
			webhooks,
			total,
			page: query.page,
			limit: query.limit,
			has_more,
			next_cursor,
		})
	}
	.await;
	call.respond(StatusCode::OK, result)
}

/// Midnight UTC of the oldest day in the window.
fn window_start(today: NaiveDate) -> NaiveDateTime {
	today
		.checked_sub_days(Days::new(HEALTH_DAYS as u64 - 1))
		.unwrap_or(today)
		.and_hms_opt(0, 0, 0)
		.unwrap_or_default()
}

/// The last [`HEALTH_DAYS`] UTC days as `YYYY-MM-DD`, oldest first.
fn day_keys(today: NaiveDate) -> Vec<String> {
	(0..HEALTH_DAYS)
		.rev()
		.map(|back| {
			today
				.checked_sub_days(Days::new(back as u64))
				.unwrap_or(today)
				.format("%Y-%m-%d")
				.to_string()
		})
		.collect()
}

fn empty_health() -> Health {
	Health {
		success_series: vec![0; HEALTH_DAYS],
		failure_series: vec![0; HEALTH_DAYS],
		..Health::default()
	}
}

/// Per-webhook series from `(webhook_id, day, successes, failures)` rows.
fn build_health(
	ids: &[String],
	today: NaiveDate,
	rows: Vec<(String, String, i64, i64)>,
) -> HashMap<String, Health> {
	let keys = day_keys(today);
	let mut by_day: HashMap<(String, String), (i64, i64)> = HashMap::with_capacity(rows.len());
	for (webhook_id, day, successes, failures) in rows {
		by_day.insert((webhook_id, day), (successes, failures));
	}
	ids.iter()
		.map(|id| {
			let mut health = Health::default();
			for key in &keys {
				let (s, f) = by_day
					.get(&(id.clone(), key.clone()))
					.copied()
					.unwrap_or((0, 0));
				health.success_series.push(s);
				health.failure_series.push(f);
				health.success_count_7d += s;
				health.failure_count_7d += f;
			}
			(id.clone(), health)
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn health_series_cover_seven_utc_days_oldest_first() {
		let today = NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
		assert_eq!(
			window_start(today),
			NaiveDate::from_ymd_opt(2026, 2, 24)
				.unwrap()
				.and_hms_opt(0, 0, 0)
				.unwrap()
		);
		let keys = day_keys(today);
		assert_eq!(keys.first().unwrap(), "2026-02-24");
		assert_eq!(keys.last().unwrap(), "2026-03-02");

		let ids = vec!["wh_a".to_string(), "wh_b".to_string()];
		let health = build_health(
			&ids,
			today,
			vec![
				("wh_a".into(), "2026-02-24".into(), 2, 1),
				("wh_a".into(), "2026-03-02".into(), 5, 0),
				("wh_a".into(), "2026-02-01".into(), 9, 9),
			],
		);
		let a = &health["wh_a"];
		assert_eq!(a.success_series, vec![2, 0, 0, 0, 0, 0, 5]);
		assert_eq!(a.failure_series, vec![1, 0, 0, 0, 0, 0, 0]);
		assert_eq!((a.success_count_7d, a.failure_count_7d), (7, 1));
		assert_eq!(health["wh_b"], empty_health());
	}
}
