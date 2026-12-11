//! `GET /v1/properties/list`: a page of property definitions.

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

use super::{COLUMNS, LIST_LIMIT, PropertyResponse, PropertyRow};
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
pub struct PropertyListResponse {
	pub object: &'static str,
	pub properties: Vec<PropertyResponse>,
	pub total: i64,
	pub page: i64,
	pub limit: i64,
	pub has_more: bool,
	pub next_cursor: Option<String>,
	pub event: &'static str,
}

pub struct PropertyQuery {
	pub cursor: Option<String>,
	pub page: i64,
	pub limit: i64,
	pub search: Option<String>,
	pub kind: Option<&'static str>,
}

pub fn query(params: &QueryParams) -> ApiResult<PropertyQuery> {
	let mut problems = Problems::default();
	let page = query_whole_number(&mut problems, params, "page", 1, None, 1);
	// The default page size is 10 here (100 elsewhere), as in TS.
	let limit = query_whole_number(&mut problems, params, "limit", 1, Some(100), 10);
	let cursor = query_cursor(&mut problems, params);
	let search = query_search(&mut problems, params);
	let kind = match params.get("type") {
		None => None,
		Some("string") => Some("string"),
		Some("number") => Some("number"),
		Some(_) => {
			problems.add("/type", "must be one of: string, number");
			None
		}
	};
	if cursor.is_none() {
		check_offset(&mut problems, page, limit);
	}
	problems.finish(
		"query",
		PropertyQuery {
			cursor,
			page,
			limit,
			search,
			kind,
		},
	)
}

/// List Contact Properties
///
/// List all properties for the organization with pagination and filtering
#[utoipa::path(
	get,
	path = "/v1/properties/list",
	tag = "Contact Properties",
	operation_id = "getApiContactsV1PropertiesList",
	params(
		("cursor" = Option<String>, Query, description = "Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination."),
		("page" = Option<i64>, Query, description = "Page number (1-based)"),
		("limit" = Option<i64>, Query, description = "Page size, 1 to 100 (default 10)"),
		("search" = Option<String>, Query, description = "Search by name"),
		("type" = Option<String>, Query, description = "Filter by type"),
	),
	responses(
		(status = 200, body = PropertyListResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_properties(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Query(params): Query<Vec<(String, String)>>,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let query = query(&QueryParams::new(params))?;
		call.limit(&LIST_LIMIT).await?;
		list(&state.db, call.org(), &query).await
	}
	.await;
	call.respond(result)
}

fn push_filters<'a>(
	qb: &mut QueryBuilder<'a, Postgres>,
	organization_id: &str,
	query: &PropertyQuery,
) {
	qb.push(" WHERE organization_id = ")
		.push_bind(organization_id.to_string())
		.push(" AND deleted_at IS NULL");
	if let Some(kind) = query.kind {
		qb.push(" AND property_type = ")
			.push_bind(kind)
			.push("::property_type");
	}
	if let Some(search) = &query.search {
		// Escaped (TS passed `%`/`_` through as wildcards).
		qb.push(" AND property_name ILIKE ")
			.push_bind(contains_pattern(search))
			.push(" ESCAPE '\\'");
	}
}

pub async fn list(
	db: &sqlx::PgPool,
	organization_id: &str,
	query: &PropertyQuery,
) -> ApiResult<PropertyListResponse> {
	let position = query.cursor.as_deref().map(decode_cursor).transpose()?;
	let offset = if position.is_some() {
		0
	} else {
		(query.page - 1) * query.limit
	};
	let mut total = QueryBuilder::<Postgres>::new("SELECT count(*) FROM contact_property");
	push_filters(&mut total, organization_id, query);
	let mut rows = QueryBuilder::<Postgres>::new(format!("SELECT {COLUMNS} FROM contact_property"));
	push_filters(&mut rows, organization_id, query);
	if let Some(position) = &position {
		rows.push(" AND (date_trunc('milliseconds', created_at), id) < (")
			.push_bind(position.created_at)
			.push("::timestamp, ")
			.push_bind(position.id.clone())
			.push(")");
	}
	rows.push(" ORDER BY date_trunc('milliseconds', created_at) DESC, id DESC LIMIT ")
		.push_bind(query.limit + 1)
		.push(" OFFSET ")
		.push_bind(offset);
	let total_query = total.build_query_scalar::<i64>();
	let rows_query = rows.build_query_as::<PropertyRow>();
	let (total, mut rows) = tokio::try_join!(total_query.fetch_one(db), rows_query.fetch_all(db))
		.map_err(errors::database)?;
	let has_more = rows.len() as i64 > query.limit;
	rows.truncate(query.limit as usize);
	let next_cursor = match rows.last() {
		Some(last) if has_more => Some(encode_cursor(last.created_at, &last.id)),
		_ => None,
	};
	Ok(PropertyListResponse {
		object: "contact_property",
		properties: rows
			.iter()
			.map(|r| PropertyResponse::new(r, None))
			.collect(),
		total,
		page: query.page,
		limit: query.limit,
		has_more,
		next_cursor,
		event: webhook_events::PROPERTY_LIST,
	})
}
