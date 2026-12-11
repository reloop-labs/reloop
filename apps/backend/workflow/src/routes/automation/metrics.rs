//! `GET /v1/automations/{automation_id}/metrics?days=`: runs by status,
//! emails and their events, per-step outcomes and a daily breakdown.

use axum::{
	extract::{Path, Query, State, rejection::QueryRejection},
	response::Response,
};
use chrono::{Duration, NaiveDate, Utc};
use reloop_service::ApiResult;

use super::require_automation_exists;
use crate::{
	access::FullAccess,
	audit::RequestInfo,
	db::{self, MetricsRows},
	models::{DailyMetrics, EmailCounts, MetricsResponse, RunCounts, RunMetrics, StepMetrics},
	routes::{Call, internal, query},
	state::AppState,
	validate::{self, MetricsParams},
};

/// Get automation metrics
///
/// Runs by status, emails sent and opened, what happened at each step, and runs started per day
#[utoipa::path(
	get,
	path = "/v1/automations/{automation_id}/metrics",
	tag = "Automations",
	operation_id = "getApiWorkflowV1AutomationsByAutomation_idMetrics",
	params(
		("automation_id" = String, Path, description = "Automation ID (auto_...)"),
		crate::models::MetricsQueryDoc,
	),
	responses(
		(status = 200, body = MetricsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_metrics(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	Path(automation_id): Path<String>,
	params: Result<Query<MetricsParams>, QueryRejection>,
) -> Response {
	let call = Call::new(&state, &access, request);
	let result = async {
		let days = validate::metrics_days(&query(params)?)?;
		let organization_id = access.organization_id();
		require_automation_exists(&state, &automation_id, organization_id).await?;
		// Midnight UTC `days - 1` days ago, so today counts as one of the days.
		let first_day = Utc::now().date_naive() - Duration::days(days - 1);
		let since = first_day.and_hms_opt(0, 0, 0).unwrap_or_default();
		let rows = db::metrics(&state.db, organization_id, &automation_id, since)
			.await
			.map_err(internal)?;
		ApiResult::Ok(build(rows, first_day, days))
	}
	.await;
	call.respond(result)
}

/// Folds the aggregates into the response (`getMetricsController`'s maps).
pub fn build(rows: MetricsRows, first_day: NaiveDate, days: i64) -> MetricsResponse {
	let mut runs = RunCounts::default();
	for row in &rows.by_status {
		runs.set(&row.key, row.total);
	}

	let mut steps: Vec<StepMetrics> = Vec::new();
	fn step_for<'s>(
		steps: &'s mut Vec<StepMetrics>,
		node_id: &str,
		node_type: &str,
	) -> &'s mut StepMetrics {
		let index = match steps.iter().position(|s| s.node_id == node_id) {
			Some(index) => index,
			None => {
				steps.push(StepMetrics {
					node_id: node_id.to_string(),
					node_type: node_type.to_string(),
					pending: 0,
					running: 0,
					completed: 0,
					skipped: 0,
					failed: 0,
					emails: EmailCounts::default(),
				});
				steps.len() - 1
			}
		};
		let entry = &mut steps[index];
		if entry.node_type.is_empty() && !node_type.is_empty() {
			entry.node_type = node_type.to_string();
		}
		entry
	}
	for row in &rows.by_step {
		let entry = step_for(&mut steps, &row.node_id, &row.node_type);
		let slot = match row.status.as_str() {
			"pending" => &mut entry.pending,
			"running" => &mut entry.running,
			"completed" => &mut entry.completed,
			"skipped" => &mut entry.skipped,
			"failed" => &mut entry.failed,
			_ => continue,
		};
		*slot = row.total;
	}

	let mut emails = EmailCounts::default();
	for row in &rows.sent_by_step {
		step_for(&mut steps, &row.key, "").emails.sent = row.total;
		emails.sent += row.total;
	}
	for row in &rows.emails_by_step {
		let Some(kind) = row.key2.as_deref() else {
			continue;
		};
		let entry = step_for(&mut steps, &row.key, "");
		if let Some(slot) = entry.emails.slot(kind) {
			*slot = row.total;
		}
		if let Some(slot) = emails.slot(kind) {
			*slot += row.total;
		}
	}

	// Every day in the range, including days with no runs.
	let mut daily: Vec<DailyMetrics> = (0..days)
		.map(|i| DailyMetrics {
			date: (first_day + Duration::days(i))
				.format("%Y-%m-%d")
				.to_string(),
			counts: RunCounts::default(),
			emails: EmailCounts::default(),
		})
		.collect();
	let day = |daily: &[DailyMetrics], date: &str| -> Option<usize> {
		daily.iter().position(|d| d.date == date)
	};
	for row in &rows.by_day {
		if let (Some(i), Some(status)) = (day(&daily, &row.key), row.key2.as_deref()) {
			daily[i].counts.set(status, row.total);
		}
	}
	for row in &rows.sent_by_day {
		if let Some(i) = day(&daily, &row.key) {
			daily[i].emails.sent = row.total;
		}
	}
	for row in &rows.events_by_day {
		if let (Some(i), Some(kind)) = (day(&daily, &row.key), row.key2.as_deref())
			&& let Some(slot) = daily[i].emails.slot(kind)
		{
			*slot = row.total;
		}
	}

	MetricsResponse {
		runs: RunMetrics {
			counts: runs,
			average_duration_ms: rows
				.average_ms
				.filter(|ms| ms.is_finite())
				.map(|ms| ms.round() as i64),
		},
		emails,
		steps,
		daily,
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::db::{Count, StepCount};

	fn count(key: &str, key2: Option<&str>, total: i64) -> Count {
		Count {
			key: key.into(),
			key2: key2.map(Into::into),
			total,
		}
	}

	#[test]
	fn folds_rows_like_the_ts_controller() {
		let first = NaiveDate::from_ymd_opt(2026, 3, 22).unwrap();
		let response = build(
			MetricsRows {
				by_status: vec![count("completed", None, 3), count("active", None, 1)],
				average_ms: Some(1499.6),
				by_step: vec![StepCount {
					node_id: "send".into(),
					node_type: "send_email".into(),
					status: "completed".into(),
					total: 3,
				}],
				emails_by_step: vec![
					count("send", Some("opened"), 2),
					count("send", Some("sent"), 9),
				],
				sent_by_step: vec![count("send", None, 3)],
				by_day: vec![count("2026-03-23", Some("completed"), 3)],
				sent_by_day: vec![count("2026-03-23", None, 3)],
				events_by_day: vec![count("2026-03-23", Some("opened"), 2)],
			},
			first,
			2,
		);
		let value = serde_json::to_value(&response).unwrap();
		assert_eq!(
			value["runs"],
			json!({"total": 4, "active": 1, "completed": 3, "cancelled": 0, "failed": 0, "averageDurationMs": 1500})
		);
		assert_eq!(
			value["emails"],
			json!({"sent": 3, "delivered": 0, "opened": 2, "clicked": 0, "bounced": 0})
		);
		assert_eq!(value["steps"][0]["nodeType"], "send_email");
		assert_eq!(value["steps"][0]["completed"], 3);
		assert_eq!(value["daily"][0]["date"], "2026-03-22");
		assert_eq!(value["daily"][1]["total"], 3);
		assert_eq!(value["daily"][1]["emails"]["opened"], 2);
		assert_eq!(value["daily"].as_array().unwrap().len(), 2);
	}
}
