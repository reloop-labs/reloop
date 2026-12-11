//! `GET /v1/list`.

use axum::{
	extract::{Query, State},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
	pagination::{decode_cursor, encode_cursor},
};

use super::{Call, organization_id};
use crate::{
	audit::RequestInfo,
	db,
	models::{TemplateListResponse, TemplateResponse},
	state::AppState,
	validate::{self, ListParams},
};

/// List templates
///
/// Lists all templates for the organization with pagination
#[utoipa::path(
	get,
	path = "/v1/list",
	tag = "Templates",
	operation_id = "getApiTemplateV1List",
	params(
		("cursor" = Option<String>, Query, description = "Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination."),
		("page" = Option<String>, Query, description = "Page number, from 1 (offset pagination)"),
		("limit" = Option<String>, Query, description = "Page size, 1 to 100 (default 10)"),
	),
	responses(
		(status = 200, body = TemplateListResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_templates(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Query(params): Query<ListParams>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = list(&state, &ctx, params).await;
	call.respond(result)
}

async fn list(
	state: &AppState,
	ctx: &AuthContext,
	params: ListParams,
) -> ApiResult<TemplateListResponse> {
	let query = validate::list_query(params)?;
	let cursor = query.cursor.as_deref().map(decode_cursor).transpose()?;
	let offset = if cursor.is_some() {
		0
	} else {
		(query.page - 1) * query.limit
	};
	let mut rows = db::list_templates(
		&state.db,
		organization_id(ctx),
		query.limit,
		offset,
		cursor.as_ref(),
	)
	.await
	.map_err(ApiError::internal)?;
	let limit = usize::try_from(query.limit).unwrap_or(usize::MAX);
	let has_more = rows.len() > limit;
	rows.truncate(limit);
	let next_cursor = rows
		.last()
		.filter(|_| has_more)
		.map(|row| encode_cursor(row.created_at, &row.id));
	let templates: Vec<TemplateResponse> = rows.into_iter().map(Into::into).collect();
	Ok(TemplateListResponse {
		total: templates.len(),
		templates,
		page: query.page,
		limit: query.limit,
		has_more,
		next_cursor,
	})
}
