//! `GET /v1/emails`: the organization's sent emails, filtered and paginated,
//! with the lifecycle status shown in the dashboard.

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
	email_status::display_status,
	js::{iso, or_empty_array},
	models::{EmailLogEntry, ListEmailLogsResponse},
	scope,
	send_origin::{self, SendKey},
	validate::{self, ListEmailLogsParams},
};

/// Query documentation only; parsed by `validate::list_email_logs_query`.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub struct ListEmailLogsQueryDoc {
	/// Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination.
	#[param(max_length = 512)]
	cursor: Option<String>,
	#[param(minimum = 1, default = 1)]
	page: Option<i64>,
	#[param(minimum = 1, maximum = 100, default = 10)]
	limit: Option<i64>,
	search: Option<String>,
	/// A delivery status (pending, sent, delivered, failed, bounced, spam, archived), or opened / clicked
	status: Option<String>,
	domain: Option<String>,
	api_key_id: Option<String>,
	#[param(format = DateTime)]
	start_date: Option<String>,
	#[param(format = DateTime)]
	end_date: Option<String>,
	/// Return only emails sent to this recipient address
	recipient: Option<String>,
}

/// List Email Logs
///
/// Returns email logs for the active organization.
#[utoipa::path(
	get,
	path = "/v1/emails",
	tag = "Logs",
	operation_id = "getApiLogsV1Emails",
	params(ListEmailLogsQueryDoc),
	responses(
		(status = 200, body = ListEmailLogsResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_email_logs(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	params: Result<Query<ListEmailLogsParams>, QueryRejection>,
) -> ApiResult<Json<ListEmailLogsResponse>> {
	let Ok(Query(params)) = params else {
		return Err(validate::malformed_query());
	};
	let query = validate::list_email_logs_query(params)?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let after = cursor_position(query.cursor.as_deref())?;
	let offset = offset(after.as_ref(), query.page, query.limit)?;
	let scope = scope::email_scope(&state.db, &ctx).await?;

	let (total, rows) = tokio::try_join!(
		db::count_email_logs(&state.db, organization_id, &scope, &query),
		db::list_email_logs(
			&state.db,
			organization_id,
			&scope,
			&query,
			after.as_ref(),
			query.limit + 1,
			offset
		),
	)
	.map_err(ApiError::internal)?;
	let page = to_page(rows, query.limit, |row| (row.created_at, &row.id));

	let keys: Vec<SendKey> = page
		.items
		.iter()
		.map(|row| SendKey {
			id: &row.id,
			source: Some(&row.source),
			tags: &row.tags,
		})
		.collect();
	let mut sends = send_origin::resolve_email_sends(&state.db, organization_id, &keys)
		.await
		.map_err(ApiError::internal)?;

	let data = page
		.items
		.into_iter()
		.map(|row| {
			let send = sends.remove(&row.id);
			EmailLogEntry {
				status: display_status(&row.status, row.event_types.iter().map(String::as_str)),
				has_attachments: Some(row.attachments.as_array().is_some_and(|a| !a.is_empty())),
				created_at: iso(row.created_at),
				source: Some(
					send.as_ref()
						.map_or_else(|| row.source.clone(), |send| send.source.clone()),
				),
				origin: send.and_then(|send| send.origin),
				to_emails: or_empty_array(row.to_emails),
				id: row.id,
				subject: row.subject,
				from_email: row.from_email,
			}
		})
		.collect();

	Ok(Json(ListEmailLogsResponse {
		object: "list",
		data,
		total,
		page: query.page,
		limit: query.limit,
		has_more: page.has_more,
		next_cursor: page.next_cursor,
	}))
}
