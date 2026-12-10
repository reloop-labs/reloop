//! `GET /v1`: the organization's keys, filtered, sorted and paginated.
//!
//! The default sort (`createdAt:desc`) paginates by cursor or by page; any
//! other sort only by page, since a cursor encodes `(createdAt, id)`.

use axum::{
	extract::{Query, State, rejection::QueryRejection},
	http::StatusCode,
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::Auth,
	pagination::{CursorPosition, decode_cursor, encode_cursor},
};
use sqlx::PgPool;

use super::Call;
use crate::{
	app::AppState,
	audit::RequestInfo,
	db::{self, ListFilter},
	errors,
	models::{ApiKeyListResponse, ApiKeyResponse, ApiKeyWithCreator, OBJECT, event},
	sort,
	validate::{self, ListParams, ListQuery},
};

/// List API keys
///
/// Lists all API keys for the user's organization
#[utoipa::path(
	get,
	path = "/v1/",
	tag = "API Keys",
	operation_id = "getApiApi-keyV1",
	params(crate::models::ListApiKeysQueryDoc),
	responses(
		(status = 200, body = ApiKeyListResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_api_keys(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	params: Result<Query<ListParams>, QueryRejection>,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result: ApiResult<ApiKeyListResponse> = async {
		let Ok(Query(params)) = params else {
			return Err(ApiError::validation("query", Vec::new()));
		};
		let query = validate::list_query(params)?;
		call.authorize(None).await?;
		list(&state.db, call.organization_id(), query).await
	}
	.await;
	call.respond(StatusCode::OK, result)
}

async fn list(
	db: &PgPool,
	organization_id: &str,
	query: ListQuery,
) -> ApiResult<ApiKeyListResponse> {
	let rules = sort::parse_api_key_sort(query.sort.as_deref());
	let cursor_sort = sort::is_default_sort(&rules);
	let after = cursor_position(query.cursor.as_deref(), cursor_sort)?;
	// With a cursor, pagination is keyset-based and `page` is ignored.
	let offset = match after {
		Some(_) => 0,
		None => (query.page - 1).saturating_mul(query.limit),
	};
	let order_by = if cursor_sort {
		sort::CURSOR_ORDER_BY.to_string()
	} else {
		sort::order_by(&rules)
	};
	let filter = ListFilter {
		organization_id,
		enabled: query.enabled,
		user_id: query.user_id.as_deref(),
		q: query.q.as_deref(),
	};

	// One extra row tells whether another page follows.
	let (total, mut rows) = tokio::try_join!(
		db::count_api_keys(db, &filter),
		db::list_api_keys(
			db,
			&filter,
			after.as_ref(),
			&order_by,
			query.limit + 1,
			offset
		),
	)
	.map_err(ApiError::internal)?;
	let has_more = rows.len() as i64 > query.limit;
	rows.truncate(query.limit as usize);
	let next_cursor = match rows.last() {
		Some(last) if has_more && cursor_sort => {
			Some(encode_cursor(last.row.created_at, &last.row.id))
		}
		_ => None,
	};

	Ok(ApiKeyListResponse {
		object: OBJECT,
		api_keys: with_scopes(db, &rows).await?,
		total,
		page: query.page,
		limit: query.limit,
		has_more,
		next_cursor,
		event: event::LIST,
	})
}

/// The decoded `cursor`, if any. 400 when combined with a non-default sort.
fn cursor_position(cursor: Option<&str>, cursor_sort: bool) -> ApiResult<Option<CursorPosition>> {
	let Some(cursor) = cursor.filter(|c| !c.is_empty()) else {
		return Ok(None);
	};
	if !cursor_sort {
		return Err(errors::cursor_with_custom_sort());
	}
	decode_cursor(cursor).map(Some)
}

/// Response bodies for `rows`, loading every key's restrictions in one query.
async fn with_scopes(db: &PgPool, rows: &[ApiKeyWithCreator]) -> ApiResult<Vec<ApiKeyResponse>> {
	let ids: Vec<String> = rows.iter().map(|key| key.row.id.clone()).collect();
	let mut scopes = db::load_scope_views(db, &ids)
		.await
		.map_err(ApiError::internal)?;
	Ok(rows
		.iter()
		.map(|key| {
			let scope = scopes.remove(&key.row.id).unwrap_or_default();
			ApiKeyResponse::from_joined(key, event::LIST, scope)
		})
		.collect())
}
