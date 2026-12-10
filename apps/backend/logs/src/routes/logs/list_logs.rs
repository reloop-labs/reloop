//! `GET /v1/list`: the organization's audit and activity logs, filtered and
//! paginated, with counts per level.

use axum::{
	Json,
	extract::{Query, State, rejection::QueryRejection},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};
use utoipa::IntoParams;

use super::{cursor_position, offset, to_page};
use crate::{
	app::AppState,
	db,
	models::{LevelStats, ListLogsResponse, LogEntry, string_enum},
	scope,
	validate::{self, ListLogsParams},
};

/// Query documentation only; parsed by `validate::list_logs_query`.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub struct ListLogsQueryDoc {
	/// Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination.
	#[param(max_length = 512)]
	cursor: Option<String>,
	/// Structured log severity level
	#[param(schema_with = level_schema)]
	level: Option<String>,
	/// Filter by event name (partial match)
	event: Option<String>,
	/// Filter by status code (number or 'success', 'error')
	status_code: Option<String>,
	/// Search across event name and metadata
	search: Option<String>,
	organization_id: Option<String>,
	/// Filter logs from this date (ISO 8601)
	#[param(format = DateTime)]
	start_date: Option<String>,
	/// Filter logs until this date (ISO 8601)
	#[param(format = DateTime)]
	end_date: Option<String>,
	/// Maximum number of log entries to return
	#[param(minimum = 1, maximum = 100)]
	limit: Option<i64>,
	/// Page number for pagination
	#[param(minimum = 1)]
	page: Option<i64>,
	/// Filter by source service (api_key, domain, mailing…)
	service: Option<String>,
	/// Filter by action verb (created, deleted, sent…)
	action: Option<String>,
	/// Filter by resource type (api_key, domain, email…)
	resource_type: Option<String>,
	/// Filter by specific resource ID
	resource_id: Option<String>,
	/// Filter by actor type
	#[param(schema_with = actor_type_schema)]
	actor_type: Option<String>,
	/// Filter by actor ID (user_id or api_key_id)
	actor_id: Option<String>,
	/// Filter by environment
	#[param(schema_with = environment_schema)]
	environment: Option<String>,
}

fn level_schema() -> utoipa::openapi::Object {
	string_enum(&validate::LOG_LEVELS)
}

fn actor_type_schema() -> utoipa::openapi::Object {
	string_enum(&validate::ACTOR_TYPES)
}

fn environment_schema() -> utoipa::openapi::Object {
	string_enum(&validate::ENVIRONMENTS)
}

/// List Logs
///
/// Returns log entries with optional filtering.
#[utoipa::path(
	get,
	path = "/v1/list",
	tag = "Logs",
	operation_id = "getApiLogsV1List",
	params(ListLogsQueryDoc),
	responses(
		(status = 200, body = ListLogsResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_logs(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	params: Result<Query<ListLogsParams>, QueryRejection>,
) -> ApiResult<Json<ListLogsResponse>> {
	// The audit log covers every action in the organization.
	scope::require_full_access(&state.db, &ctx, "the audit log").await?;
	let Ok(Query(params)) = params else {
		return Err(validate::malformed_query());
	};
	let query = validate::list_logs_query(params)?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let after = cursor_position(query.cursor.as_deref())?;
	let offset = offset(after.as_ref(), query.page, query.limit)?;

	// One extra row tells whether another page follows; the level counts
	// add up to the total.
	let (rows, levels) = tokio::try_join!(
		db::list_logs(
			&state.db,
			organization_id,
			&query,
			after.as_ref(),
			query.limit + 1,
			offset
		),
		db::count_logs_by_level(&state.db, organization_id, &query),
	)
	.map_err(ApiError::internal)?;

	let page = to_page(rows, query.limit, |row| {
		(row.created_at.naive_utc(), &row.id)
	});
	let (stats, count) = LevelStats::from_counts(levels);

	Ok(Json(ListLogsResponse {
		logs: page.items.into_iter().map(LogEntry::new).collect(),
		count,
		has_more: page.has_more,
		next_cursor: page.next_cursor,
		stats: Some(stats),
	}))
}
