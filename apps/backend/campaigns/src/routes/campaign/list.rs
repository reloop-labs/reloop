//! `GET /v1/list`: the organization's campaigns, newest first.

use axum::{
	extract::{Query, State, rejection::QueryRejection},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
	pagination::{decode_cursor, encode_cursor},
};

use super::{Call, caller_scope};
use crate::{
	audit::RequestInfo,
	db::{self, ListFilter},
	models::{CampaignListResponse, CampaignResponse},
	state::AppState,
	validate::{self, ListParams, ListQuery},
};

/// List campaigns
///
/// Lists the organization's campaigns, newest first. Filter by one or more statuses and search by name, subject or audience. Restricted API keys only see campaigns sent from addresses they may use. Paginate with page or with the cursor from nextCursor.
#[utoipa::path(
	get,
	path = "/v1/list",
	tag = "Campaigns",
	operation_id = "getApiCampaignsV1List",
	params(crate::models::ListCampaignsQueryDoc),
	responses(
		(status = 200, body = CampaignListResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_campaigns(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	params: Result<Query<ListParams>, QueryRejection>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = async {
		let Ok(Query(params)) = params else {
			return Err(ApiError::validation("query", Vec::new()));
		};
		let query = validate::list_query(params)?;
		list(&state, &ctx, query).await
	}
	.await;
	call.respond(result)
}

async fn list(
	state: &AppState,
	ctx: &AuthContext,
	query: ListQuery,
) -> ApiResult<CampaignListResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	// With a cursor, pagination is keyset-based and `page` is ignored.
	let after = query.cursor.as_deref().map(decode_cursor).transpose()?;
	let offset = match after {
		Some(_) => 0,
		None => (query.page - 1).saturating_mul(query.limit),
	};
	let scope = caller_scope(state, ctx).await?;
	let filter = ListFilter {
		organization_id,
		scope: &scope,
		statuses: &query.statuses,
		search: query.search.as_deref(),
	};
	let (total, mut rows) = tokio::try_join!(
		db::count_campaigns(&state.db, &filter),
		db::list_campaigns(&state.db, &filter, after.as_ref(), query.limit + 1, offset),
	)
	.map_err(ApiError::internal)?;
	let has_more = rows.len() as i64 > query.limit;
	rows.truncate(query.limit as usize);
	let next_cursor = match rows.last() {
		Some(last) if has_more => Some(encode_cursor(last.created_at, &last.id)),
		_ => None,
	};
	Ok(CampaignListResponse {
		// The list never names templates (one query per row otherwise).
		campaigns: rows
			.iter()
			.map(|row| CampaignResponse::new(row, None))
			.collect(),
		total,
		page: query.page,
		limit: query.limit,
		has_more,
		next_cursor,
	})
}
