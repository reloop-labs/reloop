//! `GET /v1/abuse/queue`.

use std::collections::HashMap;

use axum::{Json, extract::State};
use chrono::Duration;
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};

use super::{
	db::{self, QueueFilters},
	models::{QueueItem, QueueQuery, QueueResponse, QueueRow, RestrictionInfo},
	service::now_utc,
};
use crate::{
	extract::{QueryParams, check_query_length, contains_pattern, default_page},
	state::AppState,
};

/// Reason codes shown per organization.
const TOP_REASONS: usize = 3;

/// Top reasons per organization from `(org, reason, count)` rows that are
/// already ordered by organization, then count.
fn top_reasons(rows: Vec<(String, String, i64)>) -> HashMap<String, Vec<String>> {
	let mut out: HashMap<String, Vec<String>> = HashMap::new();
	for (organization_id, reason, _) in rows {
		let reasons = out.entry(organization_id).or_default();
		if reasons.len() < TOP_REASONS && !reason.is_empty() {
			reasons.push(reason);
		}
	}
	out
}

fn item(
	row: QueueRow,
	reasons: &mut HashMap<String, Vec<String>>,
	risk: &HashMap<String, (i64, crate::spam_risk::RiskLevel)>,
) -> QueueItem {
	let restricted = row.restricted_at.map(|at| RestrictionInfo {
		at,
		by: row.restricted_by,
		message: row.restriction_message,
		reason: row.restriction_reason,
	});
	let risk = risk.get(&row.organization_id);
	QueueItem {
		top_reasons: reasons.remove(&row.organization_id).unwrap_or_default(),
		risk_score: risk.map(|(score, _)| *score),
		risk_level: risk.map(|(_, level)| level.as_str().to_string()),
		organization_id: row.organization_id,
		name: row.name,
		status: row.status,
		restricted,
		open_events: row.open_events,
		high_events_24h: row.high_events_24h,
		strong_evidence: row.strong_evidence,
		last_event_at: row.last_event_at,
	}
}

/// List organizations in the abuse review queue
///
/// Organizations with phishing or scam events to review. `status=open`
/// (default) lists unrestricted organizations with open events, strongest
/// evidence first; `restricted` lists restricted organizations, newest
/// first; `all` lists both and organizations whose events were reviewed.
/// Each row carries event counts, the top reasons of the last 30 days and
/// the spam-risk score. `stats` ignores the filters. Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/abuse/queue",
	tag = "Admin",
	operation_id = "getApiAdminV1AbuseQueue",
	params(QueueQuery),
	responses(
		(status = 200, body = QueueResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn abuse_queue(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	QueryParams(query): QueryParams<QueueQuery>,
) -> ApiResult<Json<QueueResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let q = query.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
	if let Some(q) = q {
		check_query_length(q)?;
	}
	let filters = QueueFilters {
		status: query.status.unwrap_or_default(),
		pattern: q.map(contains_pattern),
	};
	let now = now_utc();
	let midnight = now
		.date_naive()
		.and_hms_opt(0, 0, 0)
		.unwrap_or(now.naive_utc());
	let (total, rows, stats) = tokio::try_join!(
		db::queue_total(&state.db, &filters),
		db::queue_page(
			&state.db,
			&filters,
			now - Duration::hours(24),
			page.limit,
			page.offset
		),
		db::queue_stats(&state.db, midnight.and_utc(), midnight),
	)
	.map_err(ApiError::internal)?;

	let ids: Vec<String> = rows.iter().map(|r| r.organization_id.clone()).collect();
	let (reason_rows, risk) = tokio::try_join!(
		db::reason_counts(&state.db, &ids, now - Duration::days(30)),
		crate::routes::spam::risk_by_organization(&state.db, &ids, now.naive_utc()),
	)
	.map_err(ApiError::internal)?;
	let mut reasons = top_reasons(reason_rows);
	Ok(Json(QueueResponse {
		items: rows
			.into_iter()
			.map(|row| item(row, &mut reasons, &risk))
			.collect(),
		total,
		stats,
	}))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn keeps_the_three_most_frequent_reasons() {
		let rows = vec![
			("o1".to_string(), "a".to_string(), 9),
			("o1".to_string(), "b".to_string(), 5),
			("o1".to_string(), "c".to_string(), 2),
			("o1".to_string(), "d".to_string(), 1),
			("o2".to_string(), "".to_string(), 3),
			("o2".to_string(), "z".to_string(), 1),
		];
		let top = top_reasons(rows);
		assert_eq!(top["o1"], vec!["a", "b", "c"]);
		assert_eq!(top["o2"], vec!["z"]);
	}
}
