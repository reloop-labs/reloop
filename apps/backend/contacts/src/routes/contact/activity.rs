//! `GET /stats/subscription-activity`: new subscribed contacts and
//! unsubscribes per UTC day over the last `days` days.

use std::collections::HashMap;

use axum::{
	extract::{Query, State},
	response::Response,
};
use chrono::{Duration, NaiveDate, Utc};
use reloop_service::{ApiResult, audit::RequestInfo, auth::Auth};

use super::{
	errors,
	models::SubscriptionActivityResponse,
	shared::{Call, Problems, QueryParams, query_whole_number, webhook_events},
};
use crate::state::AppState;

/// Subscription activity
///
/// Daily new subscribed contacts and unsubscribed updates over a recent window (UTC).
#[utoipa::path(
	get,
	path = "/v1/stats/subscription-activity",
	tag = "Contact",
	operation_id = "getApiContactsV1StatsSubscription-activity",
	params(("days" = Option<i64>, Query, description = "Number of UTC days to include (1–365)")),
	responses(
		(status = 200, body = SubscriptionActivityResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn subscription_activity(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Query(params): Query<Vec<(String, String)>>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = async {
		let query = QueryParams::new(params);
		let mut problems = Problems::default();
		let days = query_whole_number(&mut problems, &query, "days", 1, Some(365), 7);
		problems.finish("query", ())?;
		call.require_full_access().await?;
		activity(&state, call.org(), days, Utc::now().date_naive()).await
	}
	.await;
	call.respond(result)
}

/// The `days` UTC dates ending today, oldest first.
pub fn day_keys(days: i64, today: NaiveDate) -> Vec<NaiveDate> {
	(0..days)
		.rev()
		.map(|back| today - Duration::days(back))
		.collect()
}

pub async fn activity(
	state: &AppState,
	organization_id: &str,
	days: i64,
	today: NaiveDate,
) -> ApiResult<SubscriptionActivityResponse> {
	let keys = day_keys(days, today);
	let start = keys[0].and_hms_opt(0, 0, 0).unwrap_or_default();

	// Contacts created that day that are subscribed now.
	let subscribed = sqlx::query_as::<_, (String, i32)>(
		"SELECT to_char(date_trunc('day', created_at AT TIME ZONE 'UTC'), 'YYYY-MM-DD'), count(*)::int
		 FROM contact
		 WHERE organization_id = $1 AND deleted_at IS NULL AND status = 'subscribed' AND created_at >= $2
		 GROUP BY date_trunc('day', created_at AT TIME ZONE 'UTC')",
	)
	.bind(organization_id)
	.bind(start)
	.fetch_all(&state.db);
	// Unsubscribed contacts last updated that day (proxy for the day).
	let unsubscribed = sqlx::query_as::<_, (String, i32)>(
		"SELECT to_char(date_trunc('day', updated_at AT TIME ZONE 'UTC'), 'YYYY-MM-DD'), count(*)::int
		 FROM contact
		 WHERE organization_id = $1 AND deleted_at IS NULL AND status = 'unsubscribed' AND updated_at >= $2
		 GROUP BY date_trunc('day', updated_at AT TIME ZONE 'UTC')",
	)
	.bind(organization_id)
	.bind(start)
	.fetch_all(&state.db);
	let (subscribed, unsubscribed) =
		tokio::try_join!(subscribed, unsubscribed).map_err(errors::database)?;

	let subscribed: HashMap<String, i32> = subscribed.into_iter().collect();
	let unsubscribed: HashMap<String, i32> = unsubscribed.into_iter().collect();
	let dates: Vec<String> = keys
		.iter()
		.map(|d| d.format("%Y-%m-%d").to_string())
		.collect();
	Ok(SubscriptionActivityResponse {
		object: "contact_subscription_activity",
		days,
		subscribed: dates
			.iter()
			.map(|d| i64::from(subscribed.get(d).copied().unwrap_or(0)))
			.collect(),
		unsubscribed: dates
			.iter()
			.map(|d| i64::from(unsubscribed.get(d).copied().unwrap_or(0)))
			.collect(),
		dates,
		event: webhook_events::CONTACT_SUBSCRIPTION_ACTIVITY,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn days_end_today_oldest_first() {
		let today = NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
		let keys: Vec<String> = day_keys(3, today).iter().map(|d| d.to_string()).collect();
		assert_eq!(keys, ["2026-02-28", "2026-03-01", "2026-03-02"]);
	}
}
