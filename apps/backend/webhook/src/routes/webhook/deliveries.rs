//! `GET /v1/{webhook_id}/deliveries`: root deliveries (not manual replays),
//! newest first. Worker attempts and nested manual resends are folded into
//! each delivery's `attempts`, newest first.

use std::collections::HashMap;

use axum::{
	extract::{Path, Query, State, rejection::QueryRejection},
	http::StatusCode,
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::Auth,
	pagination::{decode_cursor, encode_cursor},
};

use super::Call;
use crate::{
	audit::RequestInfo,
	db, errors,
	models::{
		AttemptRow, DeliveryAttemptResponse, DeliveryListResponse, DeliveryResponse, DeliveryRow,
		iso, iso_opt,
	},
	state::AppState,
	validate::{self, PageParams},
};

/// List webhook deliveries
///
/// Fetches a paginated list of delivery attempts for a specific webhook
#[utoipa::path(
	get,
	path = "/v1/{webhook_id}/deliveries",
	tag = "Webhooks",
	operation_id = "getApiWebhookV1ByWebhook_idDeliveries",
	params(
		("webhook_id" = String, Path, description = "Webhook ID"),
		crate::models::ListDeliveriesQueryDoc
	),
	responses(
		(status = 200, body = DeliveryListResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_deliveries(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(webhook_id): Path<String>,
	request: RequestInfo,
	params: Result<Query<PageParams>, QueryRejection>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result: ApiResult<DeliveryListResponse> = async {
		validate::path_id("webhook_id", &webhook_id)?;
		let Ok(Query(params)) = params else {
			return Err(ApiError::validation("query", Vec::new()));
		};
		let query = validate::delivery_list_query(params)?;
		let after = query.cursor.as_deref().map(decode_cursor).transpose()?;
		let db = &state.db;

		// TS threw a plain Error here, so a missing webhook was a 500.
		if !db::webhook_in_organization(db, &webhook_id, call.organization_id())
			.await
			.map_err(ApiError::internal)?
		{
			return Err(errors::not_found(&webhook_id));
		}

		let status = query.status.as_deref();
		let limit = query.limit as i64;
		let (total, mut roots) = tokio::try_join!(
			db::count_root_deliveries(db, &webhook_id, status),
			db::list_root_deliveries(
				db,
				&webhook_id,
				status,
				after.as_ref(),
				limit + 1,
				query.offset() as i64
			),
		)
		.map_err(ApiError::internal)?;
		let has_more = roots.len() as i64 > limit;
		roots.truncate(query.limit as usize);
		let next_cursor = match roots.last() {
			Some(last) if has_more => Some(encode_cursor(last.created_at, &last.id)),
			_ => None,
		};

		let root_ids: Vec<String> = roots.iter().map(|d| d.id.clone()).collect();
		let replays = db::list_replays(db, &webhook_id, &root_ids)
			.await
			.map_err(ApiError::internal)?;
		// One query for every attempt on this page (roots and replays).
		let attempt_ids: Vec<String> = root_ids
			.iter()
			.cloned()
			.chain(replays.iter().map(|r| r.id.clone()))
			.collect();
		let attempts = db::list_attempts(db, &attempt_ids)
			.await
			.map_err(ApiError::internal)?;

		Ok(DeliveryListResponse {
			deliveries: assemble(roots, replays, attempts),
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

/// Folds attempts and replays into each root delivery, as the TS controller
/// did. Inputs are newest first.
fn assemble(
	roots: Vec<DeliveryRow>,
	replays: Vec<DeliveryRow>,
	attempts: Vec<AttemptRow>,
) -> Vec<DeliveryResponse> {
	let mut attempts_by_delivery: HashMap<String, Vec<AttemptRow>> = HashMap::new();
	for attempt in attempts {
		attempts_by_delivery
			.entry(attempt.webhook_delivery_id.clone())
			.or_default()
			.push(attempt);
	}
	let mut replays_by_root: HashMap<String, Vec<DeliveryRow>> = HashMap::new();
	for replay in replays {
		if let Some(parent) = replay.replay_of_delivery_id.clone() {
			replays_by_root.entry(parent).or_default().push(replay);
		}
	}

	roots
		.into_iter()
		.map(|d| {
			let own = attempts_by_delivery.remove(&d.id).unwrap_or_default();
			let automatic: Vec<_> = own
				.into_iter()
				.map(|a| {
					let retried = a.attempt_number > 1;
					map_attempt(a, "automatic", retried)
				})
				.collect();

			let mut manual = Vec::new();
			for replay in replays_by_root.remove(&d.id).unwrap_or_default() {
				let replay_attempts = attempts_by_delivery.remove(&replay.id).unwrap_or_default();
				if replay_attempts.is_empty() {
					// Resend queued but not attempted yet: a pending row.
					manual.push(DeliveryAttemptResponse {
						id: format!("{}:pending", replay.id),
						attempt_number: 0,
						status: replay.status,
						response_status: replay.response_status,
						response_body: replay.response_body,
						response_headers: replay.response_headers,
						duration_ms: replay.duration_ms,
						error_message: replay.error_message,
						created_at: iso(replay.created_at),
						source: "manual",
						retried_automatically: false,
						sort_at: millis(replay.created_at),
					});
				} else {
					manual.extend(
						replay_attempts
							.into_iter()
							.map(|a| map_attempt(a, "manual", false)),
					);
				}
			}

			let mut attempts: Vec<DeliveryAttemptResponse> =
				if !automatic.is_empty() || !manual.is_empty() {
					manual.into_iter().chain(automatic).collect()
				} else if d.attempt_number > 0 || d.response_status.is_some() {
					// Older deliveries may lack attempt rows.
					let at = d.last_attempt_at.unwrap_or(d.created_at);
					vec![DeliveryAttemptResponse {
						id: format!("{}:synthetic", d.id),
						attempt_number: if d.attempt_number == 0 {
							1
						} else {
							d.attempt_number
						},
						status: d.status.clone(),
						response_status: d.response_status,
						response_body: d.response_body.clone(),
						response_headers: d.response_headers.clone(),
						duration_ms: d.duration_ms,
						error_message: d.error_message.clone(),
						created_at: iso(at),
						source: "automatic",
						retried_automatically: false,
						sort_at: millis(at),
					}]
				} else {
					Vec::new()
				};
			// Newest first; stable, like Array.prototype.sort.
			attempts.sort_by_key(|a| std::cmp::Reverse(a.sort_at));

			DeliveryResponse {
				id: d.id,
				webhook_id: d.webhook_id,
				webhook_event_id: d.webhook_event_id,
				replay_of_delivery_id: d.replay_of_delivery_id,
				event_type: d.event_type,
				event_data: d.event_data,
				status: d.status,
				request_url: d.request_url,
				request_headers: d.request_headers,
				request_body: d.request_body,
				response_status: d.response_status,
				response_body: d.response_body,
				response_headers: d.response_headers,
				attempt_number: d.attempt_number,
				max_attempts: d.max_attempts,
				next_retry_at: iso_opt(d.next_retry_at),
				last_attempt_at: iso_opt(d.last_attempt_at),
				error_message: d.error_message,
				error_details: d.error_details,
				completed_at: iso_opt(d.completed_at),
				duration_ms: d.duration_ms,
				created_at: iso(d.created_at),
				attempts,
			}
		})
		.collect()
}

fn millis(at: chrono::NaiveDateTime) -> i64 {
	at.and_utc().timestamp_millis()
}

fn map_attempt(a: AttemptRow, source: &'static str, retried: bool) -> DeliveryAttemptResponse {
	DeliveryAttemptResponse {
		id: a.id,
		attempt_number: a.attempt_number,
		status: a.status,
		response_status: a.response_status,
		response_body: a.response_body,
		response_headers: a.response_headers,
		duration_ms: a.duration_ms,
		error_message: a.error_message,
		created_at: iso(a.created_at),
		source,
		retried_automatically: retried,
		sort_at: millis(a.created_at),
	}
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDateTime;
	use serde_json::json;

	use super::*;

	fn at(seconds: i64) -> NaiveDateTime {
		chrono::DateTime::from_timestamp(1_700_000_000 + seconds, 0)
			.unwrap()
			.naive_utc()
	}

	fn delivery(id: &str, replay_of: Option<&str>, created: i64) -> DeliveryRow {
		DeliveryRow {
			id: id.into(),
			webhook_id: "wh_1".into(),
			webhook_event_id: None,
			replay_of_delivery_id: replay_of.map(Into::into),
			event_type: "email.sent".into(),
			event_data: json!({}),
			status: "pending".into(),
			request_url: "https://x".into(),
			request_headers: None,
			request_body: None,
			response_status: None,
			response_body: None,
			response_headers: None,
			attempt_number: 0,
			max_attempts: 7,
			next_retry_at: None,
			last_attempt_at: None,
			error_message: None,
			error_details: None,
			completed_at: None,
			duration_ms: None,
			created_at: at(created),
		}
	}

	fn attempt(id: &str, delivery: &str, number: i32, created: i64) -> AttemptRow {
		AttemptRow {
			id: id.into(),
			webhook_delivery_id: delivery.into(),
			attempt_number: number,
			status: "failed".into(),
			response_status: Some(500),
			response_body: None,
			response_headers: None,
			duration_ms: Some(10),
			error_message: None,
			created_at: at(created),
		}
	}

	#[test]
	fn folds_attempts_and_replays_newest_first() {
		let roots = vec![
			delivery("whde_root", None, 0),
			delivery("whde_old", None, -100),
		];
		let replays = vec![
			delivery("whde_r2", Some("whde_root"), 50),
			delivery("whde_r1", Some("whde_root"), 30),
		];
		let attempts = vec![
			attempt("whda_r1a", "whde_r1", 1, 31),
			attempt("whda_2", "whde_root", 2, 10),
			attempt("whda_1", "whde_root", 1, 1),
		];
		let out = assemble(roots, replays, attempts);
		let ids: Vec<&str> = out[0].attempts.iter().map(|a| a.id.as_str()).collect();
		assert_eq!(ids, vec!["whde_r2:pending", "whda_r1a", "whda_2", "whda_1"]);
		let sources: Vec<(&str, bool)> = out[0]
			.attempts
			.iter()
			.map(|a| (a.source, a.retried_automatically))
			.collect();
		assert_eq!(
			sources,
			vec![
				("manual", false),
				("manual", false),
				("automatic", true),
				("automatic", false)
			]
		);
		assert!(out[1].attempts.is_empty());
		let json = serde_json::to_value(&out[0].attempts[0]).unwrap();
		assert!(json.get("sortAt").is_none());
		assert_eq!(json["attemptNumber"], 0);
	}

	#[test]
	fn old_deliveries_without_attempt_rows_get_a_synthetic_one() {
		let mut d = delivery("whde_legacy", None, 0);
		d.attempt_number = 0;
		d.response_status = Some(200);
		d.status = "success".into();
		d.last_attempt_at = Some(at(5));
		let out = assemble(vec![d], Vec::new(), Vec::new());
		let a = &out[0].attempts[0];
		assert_eq!(a.id, "whde_legacy:synthetic");
		assert_eq!(a.attempt_number, 1);
		assert_eq!(a.created_at, iso(at(5)));
	}
}
