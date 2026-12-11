//! `GET /v1/groups/list`: a page of the organization's groups.

use axum::{
	extract::{Query, State},
	response::Response,
};
use reloop_service::{
	ApiResult,
	audit::RequestInfo,
	auth::Auth,
	pagination::{decode_cursor, encode_cursor},
};
use serde::Serialize;
use sqlx::{Postgres, QueryBuilder};
use utoipa::ToSchema;

use super::{COLUMNS, GroupResponse, GroupRow, LIST_LIMIT};
use crate::{
	routes::contact::{
		errors,
		shared::{
			Call, Problems, QueryParams, check_offset, contains_pattern, query_cursor,
			query_search, query_whole_number, webhook_events,
		},
	},
	state::AppState,
};

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupListResponse {
	pub object: &'static str,
	pub groups: Vec<GroupResponse>,
	pub total: i64,
	pub page: i64,
	pub limit: i64,
	pub has_more: bool,
	pub next_cursor: Option<String>,
	pub event: &'static str,
}

/// List Groups
///
/// List all groups for the organization
#[utoipa::path(
	get,
	path = "/v1/groups/list",
	tag = "Groups",
	operation_id = "getApiContactsV1GroupsList",
	params(
		("cursor" = Option<String>, Query, description = "Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination."),
		("page" = Option<i64>, Query, description = "Page number (1-based)"),
		("limit" = Option<i64>, Query, description = "Page size, 1 to 100 (default 100)"),
		("search" = Option<String>, Query, description = "Search by name"),
	),
	responses(
		(status = 200, body = GroupListResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_groups(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Query(params): Query<Vec<(String, String)>>,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let params = QueryParams::new(params);
		let mut problems = Problems::default();
		let page = query_whole_number(&mut problems, &params, "page", 1, None, 1);
		let limit = query_whole_number(&mut problems, &params, "limit", 1, Some(100), 100);
		let cursor = query_cursor(&mut problems, &params);
		let search = query_search(&mut problems, &params);
		if cursor.is_none() {
			check_offset(&mut problems, page, limit);
		}
		problems.finish("query", ())?;
		call.limit(&LIST_LIMIT).await?;
		list(
			&state.db,
			call.org(),
			page,
			limit,
			cursor.as_deref(),
			search.as_deref(),
		)
		.await
	}
	.await;
	call.respond(result)
}

fn push_filters(qb: &mut QueryBuilder<'_, Postgres>, organization_id: &str, search: Option<&str>) {
	qb.push(" WHERE organization_id = ")
		.push_bind(organization_id.to_string())
		.push(" AND deleted_at IS NULL");
	if let Some(search) = search {
		// Escaped (TS passed `%`/`_` through as wildcards).
		qb.push(" AND name ILIKE ")
			.push_bind(contains_pattern(search))
			.push(" ESCAPE '\\'");
	}
}

pub async fn list(
	db: &sqlx::PgPool,
	organization_id: &str,
	page: i64,
	limit: i64,
	cursor: Option<&str>,
	search: Option<&str>,
) -> ApiResult<GroupListResponse> {
	let position = cursor.map(decode_cursor).transpose()?;
	let offset = if position.is_some() {
		0
	} else {
		(page - 1) * limit
	};
	let mut total = QueryBuilder::<Postgres>::new(r#"SELECT count(*) FROM "group""#);
	push_filters(&mut total, organization_id, search);
	let mut rows = QueryBuilder::<Postgres>::new(format!(r#"SELECT {COLUMNS} FROM "group""#));
	push_filters(&mut rows, organization_id, search);
	if let Some(position) = &position {
		rows.push(" AND (date_trunc('milliseconds', created_at), id) < (")
			.push_bind(position.created_at)
			.push("::timestamp, ")
			.push_bind(position.id.clone())
			.push(")");
	}
	rows.push(" ORDER BY date_trunc('milliseconds', created_at) DESC, id DESC LIMIT ")
		.push_bind(limit + 1)
		.push(" OFFSET ")
		.push_bind(offset);
	let total_query = total.build_query_scalar::<i64>();
	let rows_query = rows.build_query_as::<GroupRow>();
	let (total, mut rows) = tokio::try_join!(total_query.fetch_one(db), rows_query.fetch_all(db))
		.map_err(errors::database)?;
	let has_more = rows.len() as i64 > limit;
	rows.truncate(limit as usize);
	let next_cursor = match rows.last() {
		Some(last) if has_more => Some(encode_cursor(last.created_at, &last.id)),
		_ => None,
	};
	Ok(GroupListResponse {
		object: "contact_group",
		groups: rows
			.iter()
			.map(|r| GroupResponse::new(r, false, None))
			.collect(),
		total,
		page,
		limit,
		has_more,
		next_cursor,
		event: webhook_events::GROUP_LIST,
	})
}
