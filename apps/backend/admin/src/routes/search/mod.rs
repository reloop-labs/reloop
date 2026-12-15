//! Search route, ported from `routes/admin/search/search.route.ts` and
//! `search.controllers.ts`.
//!
//! Changes from TS: the term is escaped for `ILIKE` (a `%` or `_` in it no
//! longer acts as a wildcard) and bounded to [`crate::extract::MAX_QUERY_LENGTH`]
//! characters, since it is matched against unindexed columns.

mod db;
mod models;

use axum::{Json, Router, extract::State, routing::get};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use sqlx::PgPool;
use utoipa::OpenApi;

use self::models::{SearchQuery, SearchResponse};
use crate::{
	extract::{QueryParams, check_query_length, contains_pattern, page},
	state::AppState,
};

/// `limit` when absent.
pub const DEFAULT_LIMIT: i64 = 8;
/// Largest `limit`.
pub const MAX_LIMIT: i64 = 20;

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(search), components(schemas(SearchResponse)))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new().route("/v1/search", get(search))
}

/// The trimmed term and limit, or `None` for a blank term.
fn search_term(query: &SearchQuery) -> Result<Option<(String, i64)>, ApiError> {
	let limit = page(query.limit, None, DEFAULT_LIMIT, MAX_LIMIT)?.limit;
	let term = query.q.as_deref().unwrap_or_default().trim();
	if term.is_empty() {
		return Ok(None);
	}
	check_query_length(term)?;
	Ok(Some((contains_pattern(term), limit)))
}

/// Global search across users, organizations, and domains
///
/// Platform admin only. Case-insensitive substring match on user email and
/// name, organization name and slug, and live domain names; newest first,
/// up to `limit` (default 8, at most 20) of each.
#[utoipa::path(
	get,
	path = "/v1/search",
	tag = "Admin",
	operation_id = "getApiAdminV1Search",
	params(SearchQuery),
	responses(
		(status = 200, body = SearchResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn search(
	AuthAdmin(_ctx): AuthAdmin,
	State(db): State<PgPool>,
	QueryParams(query): QueryParams<SearchQuery>,
) -> ApiResult<Json<SearchResponse>> {
	let Some((pattern, limit)) = search_term(&query)? else {
		return Ok(Json(SearchResponse::default()));
	};
	let (users, organizations, domains) = tokio::try_join!(
		db::users(&db, &pattern, limit),
		db::organizations(&db, &pattern, limit),
		db::domains(&db, &pattern, limit),
	)
	.map_err(ApiError::internal)?;
	Ok(Json(SearchResponse {
		users,
		organizations,
		domains,
	}))
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn query(q: Option<&str>, limit: Option<i64>) -> SearchQuery {
		SearchQuery {
			q: q.map(Into::into),
			limit,
		}
	}

	#[test]
	fn terms_and_limits() {
		assert_eq!(search_term(&query(None, None)).unwrap(), None);
		assert_eq!(search_term(&query(Some("   "), None)).unwrap(), None);
		assert_eq!(
			search_term(&query(Some(" acme_ "), None)).unwrap(),
			Some(("%acme\\_%".to_string(), 8))
		);
		assert_eq!(
			search_term(&query(Some("a"), Some(20))).unwrap(),
			Some(("%a%".to_string(), 20))
		);
		assert_eq!(
			search_term(&query(Some("a"), Some(21))).unwrap_err().status,
			422
		);
		assert_eq!(
			search_term(&query(Some("a"), Some(0))).unwrap_err().status,
			422
		);
		let long = "x".repeat(crate::extract::MAX_QUERY_LENGTH + 1);
		assert_eq!(
			search_term(&query(Some(&long), None)).unwrap_err().status,
			422
		);
	}

	#[test]
	fn empty_response_shape() {
		assert_eq!(
			serde_json::to_value(SearchResponse::default()).unwrap(),
			json!({ "users": [], "organizations": [], "domains": [] })
		);
	}
}
