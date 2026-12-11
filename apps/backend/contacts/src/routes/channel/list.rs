//! `GET /v1/channels/list`: a page of channels with their enrolled counts.

use std::collections::HashMap;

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
use sqlx::{PgPool, Postgres, QueryBuilder};
use utoipa::ToSchema;

use super::{COLUMNS, ChannelResponse, ChannelRow, LIST_LIMIT};
use crate::{
	routes::contact::{
		errors,
		shared::{
			Call, Problems, QueryParams, check_offset, query_cursor, query_whole_number,
			webhook_events,
		},
	},
	state::AppState,
};

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChannelListResponse {
	pub object: &'static str,
	pub channels: Vec<ChannelResponse>,
	pub total: i64,
	pub page: i64,
	pub limit: i64,
	pub has_more: bool,
	pub next_cursor: Option<String>,
	pub event: &'static str,
}

/// List Channels
///
/// Retrieves a paginated list of channels
#[utoipa::path(
	get,
	path = "/v1/channels/list",
	tag = "Channels",
	operation_id = "getApiContactsV1ChannelsList",
	params(
		("cursor" = Option<String>, Query, description = "Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination."),
		("page" = Option<i64>, Query, description = "Page number (1-based)"),
		("limit" = Option<i64>, Query, description = "Page size, 1 to 100 (default 100)"),
	),
	responses(
		(status = 200, body = ChannelListResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_channels(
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
		if cursor.is_none() {
			check_offset(&mut problems, page, limit);
		}
		problems.finish("query", ())?;
		call.limit(&LIST_LIMIT).await?;
		list(&state.db, call.org(), page, limit, cursor.as_deref()).await
	}
	.await;
	call.respond(result)
}

pub async fn list(
	db: &PgPool,
	organization_id: &str,
	page: i64,
	limit: i64,
	cursor: Option<&str>,
) -> ApiResult<ChannelListResponse> {
	let position = cursor.map(decode_cursor).transpose()?;
	let offset = if position.is_some() {
		0
	} else {
		(page - 1) * limit
	};
	let total = sqlx::query_scalar::<_, i64>(
		"SELECT count(*) FROM channel WHERE organization_id = $1 AND deleted_at IS NULL",
	)
	.bind(organization_id)
	.fetch_one(db);
	let mut rows = QueryBuilder::<Postgres>::new(format!(
		"SELECT {COLUMNS} FROM channel WHERE organization_id = "
	));
	rows.push_bind(organization_id.to_string())
		.push(" AND deleted_at IS NULL");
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
	let rows_query = rows.build_query_as::<ChannelRow>();
	let (total, mut rows) =
		tokio::try_join!(total, rows_query.fetch_all(db)).map_err(errors::database)?;
	let has_more = rows.len() as i64 > limit;
	rows.truncate(limit as usize);
	let next_cursor = match rows.last() {
		Some(last) if has_more => Some(encode_cursor(last.created_at, &last.id)),
		_ => None,
	};

	let mut counts: HashMap<String, i64> = HashMap::new();
	if !rows.is_empty() {
		let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
		let found: Vec<(String, i64)> = sqlx::query_as(
			"SELECT channel_id, count(*) FROM channel_subscription
			 WHERE channel_id = ANY($1) AND status = 'enrolled' AND deleted_at IS NULL
			 GROUP BY channel_id",
		)
		.bind(&ids)
		.fetch_all(db)
		.await
		.map_err(errors::database)?;
		counts.extend(found);
	}

	Ok(ChannelListResponse {
		object: "channel",
		channels: rows
			.iter()
			.map(|row| {
				let mut item = ChannelResponse::new(row, false, None);
				item.subscriber_count = Some(counts.get(&row.id).copied().unwrap_or(0));
				item
			})
			.collect(),
		total,
		page,
		limit,
		has_more,
		next_cursor,
		event: webhook_events::CHANNEL_LIST,
	})
}
