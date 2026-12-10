//! `GET /v1/contacts/{contact_id}/history`: profile and membership actions
//! for one contact (updates, groups, channels), from the audit log.

use std::collections::{BTreeSet, HashMap};

use axum::{
	Json,
	extract::{Path, Query, State, rejection::QueryRejection},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};
use utoipa::IntoParams;

use super::{cursor_position, offset, to_page};
use crate::{
	app::AppState,
	contact_history::{
		resolve_contact_history_changes, summary_from_changes, title_for_contact_action,
	},
	db,
	js::{iso_utc, or_empty_object},
	models::{ActivityLogRow, ContactHistoryEntry, ContactHistoryResponse},
	scope,
	validate::{self, ContactHistoryParams},
};

/// Query documentation only; parsed by `validate::contact_history_query`.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub struct ContactHistoryQueryDoc {
	/// Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination.
	#[param(max_length = 512)]
	cursor: Option<String>,
	#[param(minimum = 1, default = 1)]
	page: Option<i64>,
	#[param(minimum = 1, maximum = 50, default = 20)]
	limit: Option<i64>,
}

/// Get Contact Action History
///
/// Returns profile and membership actions for a contact (updates, groups, channels). Powers the Activity timeline on contact detail pages alongside email activity.
#[utoipa::path(
	get,
	path = "/v1/contacts/{contact_id}/history",
	tag = "Logs",
	operation_id = "getApiLogsV1ContactsByContact_idHistory",
	params(
		("contact_id" = String, Path, description = "Contact ID", min_length = 1),
		ContactHistoryQueryDoc,
	),
	responses(
		(status = 200, body = ContactHistoryResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn contact_history(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(contact_id): Path<String>,
	params: Result<Query<ContactHistoryParams>, QueryRejection>,
) -> ApiResult<Json<ContactHistoryResponse>> {
	// Audit rows of a contact, written by every sender in the organization.
	scope::require_full_access(&state.db, &ctx, "contact history").await?;
	validate::path_id("contact_id", &contact_id)?;
	let Ok(Query(params)) = params else {
		return Err(validate::malformed_query());
	};
	let query = validate::contact_history_query(params)?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let after = cursor_position(query.cursor.as_deref())?;
	let offset = offset(after.as_ref(), query.page, query.limit)?;
	let db = &state.db;

	let (total, rows) = tokio::try_join!(
		db::count_contact_history(db, organization_id, &contact_id),
		db::contact_history(
			db,
			organization_id,
			&contact_id,
			after.as_ref(),
			query.limit + 1,
			offset
		),
	)
	.map_err(ApiError::internal)?;
	let page = to_page(rows, query.limit, |row| {
		(row.created_at.naive_utc(), &row.id)
	});

	// Actor display names, in bulk.
	let actor_ids = |kind: &str| -> Vec<String> {
		page.items
			.iter()
			.filter(|row| row.actor_type == kind)
			.filter_map(|row| row.actor_id.clone().filter(|id| !id.is_empty()))
			.collect::<BTreeSet<_>>()
			.into_iter()
			.collect()
	};
	let (user_ids, api_key_ids) = (actor_ids("user"), actor_ids("api_key"));
	let (users, api_keys) = tokio::try_join!(
		db::users_by_id(db, &user_ids),
		db::api_key_names(db, &api_key_ids),
	)
	.map_err(ApiError::internal)?;
	let users: HashMap<String, (String, String, Option<String>)> = users
		.into_iter()
		.map(|(id, name, email, image)| (id, (name, email, image)))
		.collect();
	let api_keys: HashMap<String, Option<String>> = api_keys.into_iter().collect();

	let data = page
		.items
		.into_iter()
		.map(|row| entry(row, &users, &api_keys))
		.collect();

	Ok(Json(ContactHistoryResponse {
		object: "contact_history",
		contact_id,
		data,
		total,
		page: query.page,
		limit: query.limit,
		has_more: page.has_more,
		next_cursor: page.next_cursor,
	}))
}

/// `name.trim() || fallback`.
fn trimmed(name: &str) -> Option<String> {
	let name = name.trim();
	(!name.is_empty()).then(|| name.to_string())
}

fn entry(
	row: ActivityLogRow,
	users: &HashMap<String, (String, String, Option<String>)>,
	api_keys: &HashMap<String, Option<String>>,
) -> ContactHistoryEntry {
	let action = if row.action.is_empty() {
		match row.event.rsplit('.').next() {
			Some(last) if !last.is_empty() => last.to_string(),
			_ => "updated".to_string(),
		}
	} else {
		row.action.clone()
	};
	let changes = resolve_contact_history_changes(
		&action,
		&row.metadata,
		&row.request_body,
		&row.request_details,
	);

	let actor_id = row.actor_id.clone().filter(|id| !id.is_empty());
	let (actor_name, actor_image) = match (row.actor_type.as_str(), actor_id.as_deref()) {
		("user", Some(id)) => match users.get(id) {
			Some((name, email, image)) => (
				trimmed(name).or_else(|| (!email.is_empty()).then(|| email.clone())),
				image.clone(),
			),
			None => (None, None),
		},
		("api_key", Some(id)) => (
			Some(
				api_keys
					.get(id)
					.and_then(|name| name.as_deref().and_then(trimmed))
					.unwrap_or_else(|| "API key".to_string()),
			),
			None,
		),
		("system", _) => (Some("System".to_string()), None),
		_ => (None, None),
	};

	ContactHistoryEntry {
		id: row.id,
		event: row.event,
		title: title_for_contact_action(&action),
		summary: summary_from_changes(changes.as_deref()),
		action,
		created_at: iso_utc(row.created_at),
		actor_type: (!row.actor_type.is_empty()).then_some(row.actor_type),
		actor_id: row.actor_id,
		actor_name,
		actor_image,
		changes,
		request_body: row.request_body,
		metadata: or_empty_object(row.metadata),
	}
}
