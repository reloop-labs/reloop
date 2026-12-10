//! `GET /v1/emails/contact-activity`: every email sent to one address, with
//! event timelines, lifetime counts and an engagement score. Powers the
//! Activity section on contact detail pages.

use std::collections::HashMap;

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
	engagement_score::score_contact_engagement,
	js::iso,
	models::{ContactActivityEmailEntry, ContactActivityEvent, ContactActivityResponse},
	scope,
	validate::{self, ContactActivityParams},
};

/// Query documentation only; parsed by `validate::contact_activity_query`.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub struct ContactActivityQueryDoc {
	/// Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination.
	#[param(max_length = 512)]
	cursor: Option<String>,
	/// Recipient email address
	email: String,
	#[param(minimum = 1, default = 1)]
	page: Option<i64>,
	#[param(minimum = 1, maximum = 50, default = 10)]
	limit: Option<i64>,
}

/// Get Contact Email Activity
///
/// Returns all emails sent to a given recipient address with full event timelines. Used to power the Activity section on contact detail pages.
#[utoipa::path(
	get,
	path = "/v1/emails/contact-activity",
	tag = "Logs",
	operation_id = "getApiLogsV1EmailsContact-activity",
	params(ContactActivityQueryDoc),
	responses(
		(status = 200, body = ContactActivityResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn contact_activity(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	params: Result<Query<ContactActivityParams>, QueryRejection>,
) -> ApiResult<Json<ContactActivityResponse>> {
	let Ok(Query(params)) = params else {
		return Err(validate::malformed_query());
	};
	let query = validate::contact_activity_query(params)?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let after = cursor_position(query.cursor.as_deref())?;
	let offset = offset(after.as_ref(), query.page, query.limit)?;
	let db = &state.db;
	let scope = scope::email_scope(db, &ctx).await?;

	let (total, rows, stats) = tokio::try_join!(
		db::count_contact_emails(db, organization_id, &scope, &query.email),
		db::contact_emails(
			db,
			organization_id,
			&scope,
			&query,
			after.as_ref(),
			query.limit + 1,
			offset
		),
		db::contact_engagement_stats(db, organization_id, &scope, &query.email),
	)
	.map_err(ApiError::internal)?;
	let page = to_page(rows, query.limit, |row| (row.created_at, &row.id));

	// Every event of the page in one query.
	let ids: Vec<String> = page.items.iter().map(|row| row.id.clone()).collect();
	let mut events: HashMap<String, Vec<ContactActivityEvent>> = HashMap::new();
	for event in db::events_for_emails(db, &ids)
		.await
		.map_err(ApiError::internal)?
	{
		events
			.entry(event.email_log_id)
			.or_default()
			.push(ContactActivityEvent {
				id: event.id,
				kind: event.kind,
				metadata: event.metadata.filter(|m| !m.is_null()),
				created_at: iso(event.created_at),
			});
	}

	let data = page
		.items
		.into_iter()
		.map(|row| ContactActivityEmailEntry {
			events: events.remove(&row.id).unwrap_or_default(),
			id: row.id,
			subject: row.subject,
			from_email: row.from_email,
			to_emails: row.to_emails,
			status: row.status,
			sent_at: row.sent_at.map(iso),
			delivered_at: row.delivered_at.map(iso),
			failed_at: row.failed_at.map(iso),
			error_message: row.error_message,
			created_at: iso(row.created_at),
		})
		.collect();

	Ok(Json(ContactActivityResponse {
		object: "contact_activity",
		email: query.email,
		data,
		total,
		page: query.page,
		limit: query.limit,
		has_more: page.has_more,
		next_cursor: page.next_cursor,
		engagement: score_contact_engagement(stats),
		stats,
	}))
}
