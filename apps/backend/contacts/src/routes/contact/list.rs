//! `GET /list`: a page of contacts with the org's audience counts.
//!
//! Three statements per page whatever its size: the counts and the page run
//! together, then properties, the org's channels and the page's enrollments
//! run together for the page's ids.

use std::collections::HashMap;

use axum::{
	extract::{Query, State},
	response::Response,
};
use reloop_service::{
	ApiResult,
	audit::RequestInfo,
	auth::Auth,
	pagination::{CursorPosition, decode_cursor, encode_cursor},
};
use serde_json::{Map, Value};
use sqlx::{Postgres, QueryBuilder};

use super::{
	errors,
	models::{
		CONTACT_COLUMNS, ChannelRef, ContactListResponse, ContactResponse, ContactRow,
		subscription_of,
	},
	shared::{Call, QueryParams, contains_pattern, webhook_events},
	validate::{ContactQuery, contact_query},
};
use crate::state::AppState;

/// List Contacts
///
/// Retrieves a paginated list of contacts with optional filtering and search. Pass channelId to return only contacts enrolled in that channel.
#[utoipa::path(
	get,
	path = "/v1/list",
	tag = "Contact",
	operation_id = "getApiContactsV1List",
	params(
		("cursor" = Option<String>, Query, description = "Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination."),
		("page" = Option<i64>, Query, description = "Page number (1-based)"),
		("limit" = Option<i64>, Query, description = "Page size, 1 to 100 (default 100)"),
		("search" = Option<String>, Query, description = "Search by email"),
		("status" = Option<String>, Query, description = "Filter by status. Pass one status, or several comma-separated (e.g. subscribed,blocked) to match any of them."),
		("channelId" = Option<String>, Query, description = "Filter to contacts enrolled in this channel (status = enrolled)"),
		("suppressed" = Option<bool>, Query, description = "Only contacts on the suppression list (blocked, or suppressed after a hard bounce, full mailbox or spam complaint). Sorted by most recently suppressed."),
	),
	responses(
		(status = 200, body = ContactListResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_contacts(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Query(params): Query<Vec<(String, String)>>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = async {
		let query = contact_query(&QueryParams::new(params))?;
		call.require_full_access().await?;
		list(&state, call.org(), &query).await
	}
	.await;
	call.respond(result)
}

fn has_match(query: &ContactQuery) -> bool {
	!query.statuses.is_empty() || query.suppressed || query.search.is_some()
}

/// The `matchFilters` of the TS controller: status, suppressed and search,
/// joined with AND. Call only when [`has_match`].
fn push_match(qb: &mut QueryBuilder<'_, Postgres>, query: &ContactQuery) {
	let mut any = false;
	let mut and = |qb: &mut QueryBuilder<'_, Postgres>| {
		if any {
			qb.push(" AND ");
		}
		any = true;
	};
	if !query.statuses.is_empty() {
		and(qb);
		let statuses: Vec<String> = query.statuses.iter().map(|s| s.to_string()).collect();
		qb.push("contact.status::text = ANY(")
			.push_bind(statuses)
			.push(")");
	}
	if query.suppressed {
		and(qb);
		// The definition mail enforces at send time (step-2b-check-suppressions).
		qb.push("(contact.status = 'blocked' OR contact.suppression_reason IS NOT NULL)");
	}
	if let Some(search) = &query.search {
		and(qb);
		qb.push("contact.email ILIKE ")
			.push_bind(contains_pattern(search))
			.push(" ESCAPE '\\'");
	}
}

fn push_enrolled_in(qb: &mut QueryBuilder<'_, Postgres>, channel_id: &str, organization_id: &str) {
	qb.push(
		" AND EXISTS (SELECT 1 FROM channel_subscription cs WHERE cs.contact_id = contact.id AND cs.channel_id = ",
	)
	.push_bind(channel_id.to_string())
	.push(" AND cs.organization_id = ")
	.push_bind(organization_id.to_string())
	.push(" AND cs.status = 'enrolled' AND cs.deleted_at IS NULL)");
}

#[derive(sqlx::FromRow)]
struct Counts {
	total_matching: i64,
	total_contacts: i64,
	subscribed: i64,
	unsubscribed: i64,
}

pub async fn list(
	state: &AppState,
	organization_id: &str,
	query: &ContactQuery,
) -> ApiResult<ContactListResponse> {
	// `suppressed` sorts by suppressedAt, which cursors cannot follow.
	if query.cursor.is_some() && query.suppressed {
		return Err(errors::cursor_with_suppressed());
	}
	let position: Option<CursorPosition> =
		query.cursor.as_deref().map(decode_cursor).transpose()?;
	let offset = if position.is_some() {
		0
	} else {
		(query.page - 1) * query.limit
	};

	let mut counts = QueryBuilder::<Postgres>::new("SELECT ");
	if !has_match(query) {
		counts.push("count(*)");
	} else {
		counts.push("count(*) FILTER (WHERE ");
		push_match(&mut counts, query);
		counts.push(")");
	}
	counts
		.push(
			" AS total_matching, count(*) AS total_contacts,
		 count(*) FILTER (WHERE contact.status = 'subscribed') AS subscribed,
		 count(*) FILTER (WHERE contact.status = 'unsubscribed') AS unsubscribed
		 FROM contact WHERE contact.organization_id = ",
		)
		.push_bind(organization_id.to_string())
		.push(" AND contact.deleted_at IS NULL");
	if let Some(channel_id) = &query.channel_id {
		push_enrolled_in(&mut counts, channel_id, organization_id);
	}

	let mut rows = QueryBuilder::<Postgres>::new(format!(
		"SELECT {CONTACT_COLUMNS} FROM contact WHERE contact.organization_id = "
	));
	rows.push_bind(organization_id.to_string())
		.push(" AND contact.deleted_at IS NULL");
	if has_match(query) {
		rows.push(" AND ");
		push_match(&mut rows, query);
	}
	if let Some(channel_id) = &query.channel_id {
		push_enrolled_in(&mut rows, channel_id, organization_id);
	}
	if let Some(position) = &position {
		rows.push(" AND (date_trunc('milliseconds', contact.created_at), contact.id) < (")
			.push_bind(position.created_at)
			.push("::timestamp, ")
			.push_bind(position.id.clone())
			.push(")");
	}
	if query.suppressed {
		rows.push(
			" ORDER BY contact.suppressed_at DESC NULLS LAST, contact.updated_at DESC, contact.id DESC",
		);
	} else {
		rows.push(" ORDER BY date_trunc('milliseconds', contact.created_at) DESC, contact.id DESC");
	}
	rows.push(" LIMIT ")
		.push_bind(query.limit + 1)
		.push(" OFFSET ")
		.push_bind(offset);

	let counts_query = counts.build_query_as::<Counts>();
	let rows_query = rows.build_query_as::<ContactRow>();
	let (counts, mut contacts) = tokio::try_join!(
		counts_query.fetch_one(&state.db),
		rows_query.fetch_all(&state.db)
	)
	.map_err(errors::database)?;

	let has_more = contacts.len() as i64 > query.limit;
	contacts.truncate(query.limit as usize);
	let next_cursor = match contacts.last() {
		Some(last) if has_more && !query.suppressed => {
			Some(encode_cursor(last.created_at, &last.id))
		}
		_ => None,
	};

	let items = decorate(state, organization_id, &contacts).await?;
	Ok(ContactListResponse {
		object: "contact",
		contacts: items,
		total: counts.total_matching,
		page: query.page,
		limit: query.limit,
		has_more,
		next_cursor,
		total_contacts: counts.total_contacts,
		subscribed_contacts: counts.subscribed,
		unsubscribed_contacts: counts.unsubscribed,
		event: webhook_events::CONTACT_LIST,
	})
}

/// Properties and channel enrollments for a page of contacts.
async fn decorate(
	state: &AppState,
	organization_id: &str,
	contacts: &[ContactRow],
) -> ApiResult<Vec<ContactResponse>> {
	if contacts.is_empty() {
		return Ok(Vec::new());
	}
	let ids: Vec<&str> = contacts.iter().map(|c| c.id.as_str()).collect();
	// As in TS, this read does not filter soft-deleted values.
	let properties = sqlx::query_as::<_, (String, String, String)>(
		"SELECT cpv.contact_id, cp.property_name, cpv.value
		 FROM contact_property_value cpv JOIN contact_property cp ON cpv.property_id = cp.id
		 WHERE cpv.contact_id = ANY($1)",
	)
	.bind(&ids)
	.fetch_all(&state.db);
	// Only explicit enrollments in live channels of the organization (TS
	// loaded every channel of the org and filtered in memory).
	let enrollments = sqlx::query_as::<_, (String, String, String, String)>(
		"SELECT cs.contact_id, c.id, c.name, cs.status::text
		 FROM channel_subscription cs JOIN channel c ON cs.channel_id = c.id
		 WHERE cs.contact_id = ANY($1) AND cs.deleted_at IS NULL
		   AND c.organization_id = $2 AND c.deleted_at IS NULL
		 ORDER BY c.created_at, c.id",
	)
	.bind(&ids)
	.bind(organization_id)
	.fetch_all(&state.db);
	let (properties, enrollments) =
		tokio::try_join!(properties, enrollments).map_err(errors::database)?;

	let mut property_map: HashMap<String, Map<String, Value>> = HashMap::new();
	for (contact_id, name, value) in properties {
		property_map
			.entry(contact_id)
			.or_default()
			.insert(name, Value::String(value));
	}
	let mut channel_map: HashMap<String, Vec<ChannelRef>> = HashMap::new();
	for (contact_id, id, name, status) in enrollments {
		channel_map.entry(contact_id).or_default().push(ChannelRef {
			id,
			name,
			subscription: subscription_of(&status),
		});
	}

	Ok(contacts
		.iter()
		.map(|contact| {
			let channels = channel_map.remove(&contact.id).unwrap_or_default();
			let properties = property_map.remove(&contact.id).unwrap_or_default();
			ContactResponse::from_row(contact, properties, Vec::new(), channels)
		})
		.collect())
}
